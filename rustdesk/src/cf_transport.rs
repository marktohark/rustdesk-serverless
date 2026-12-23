//! A continuous byte stream over replaceable DataChannels. RustDesk's existing
//! authenticated stream encryption runs above this adapter, unchanged.
use hbb_common::{
    anyhow::{anyhow, bail, ensure},
    bytes::Bytes,
    tcp::FramedStream,
    tokio::{
        self,
        io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf},
        sync::{mpsc, oneshot, watch},
        task::JoinHandle,
        time::{Duration, Instant},
    },
    webrtc::WebRTCStream,
    ResultType, Stream,
};
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    task::{Context, Poll},
};

const CHUNK: usize = 32 * 1024;
const WINDOW: usize = 4 * 1024 * 1024;
const HEADER: usize = 17;

#[derive(Clone)]
pub struct Handle {
    commands: mpsc::Sender<Command>,
    stopped: watch::Receiver<bool>,
    bytes: Arc<AtomicU64>,
}
impl Handle {
    pub fn stopped(&self) -> bool {
        *self.stopped.borrow()
    }
    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }
    pub async fn replace(&self, stream: WebRTCStream) -> ResultType<()> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(Command::Replace(stream, tx))
            .await
            .map_err(|_| anyhow!("Desktop session ended"))?;
        rx.await
            .map_err(|_| anyhow!("DataChannel handover interrupted"))??;
        Ok(())
    }
    pub async fn fail(&self, reason: &str) {
        let _ = self.commands.send(Command::Fail(reason.to_owned())).await;
    }
}

enum Command {
    Replace(WebRTCStream, oneshot::Sender<ResultType<()>>),
    Fail(String),
}
enum Event {
    Packet(u64, Bytes),
    Broken(u64, String),
    Delivered(u64),
    End,
}
struct Route {
    id: u64,
    stream: WebRTCStream,
    tx: mpsc::Sender<Vec<u8>>,
    reader: JoinHandle<()>,
    writer: JoinHandle<()>,
}
impl Drop for Route {
    fn drop(&mut self) {
        self.reader.abort();
        self.writer.abort();
        self.stream.close_detached();
    }
}
impl Route {
    fn new(id: u64, stream: WebRTCStream, events: mpsc::Sender<Event>) -> Self {
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(32);
        let mut read = stream.clone();
        let mut write = stream.clone();
        let input = events.clone();
        let reader = tokio::spawn(async move {
            loop {
                match read.next().await {
                    Some(Ok(bytes)) => {
                        if input.send(Event::Packet(id, bytes.freeze())).await.is_err() {
                            break;
                        }
                    }
                    _ => {
                        let _ = input
                            .send(Event::Broken(id, "DataChannel receive failed".into()))
                            .await;
                        break;
                    }
                }
            }
        });
        let writer = tokio::spawn(async move {
            write.set_send_timeout(15000);
            while let Some(data) = rx.recv().await {
                if write.send_raw(data).await.is_err() {
                    let _ = events
                        .send(Event::Broken(id, "DataChannel send failed".into()))
                        .await;
                    break;
                }
            }
        });
        Self {
            id,
            stream,
            tx,
            reader,
            writer,
        }
    }
}

struct Pipe {
    inner: DuplexStream,
    failure: Arc<Mutex<Option<String>>>,
}
impl AsyncRead for Pipe {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if let Some(reason) = self.failure.lock().unwrap().as_ref() {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                reason.clone(),
            )));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}
impl AsyncWrite for Pipe {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

fn frame(seq: u64, ack: u64, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + data.len());
    out.push(if data.is_empty() { 0 } else { 1 });
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&ack.to_be_bytes());
    out.extend_from_slice(data);
    out
}
fn parse(packet: Bytes) -> ResultType<(u64, u64, Bytes)> {
    ensure!(
        packet.len() >= HEADER && packet.len() <= HEADER + CHUNK,
        "Invalid Worker transport frame size"
    );
    let seq = u64::from_be_bytes(packet[1..9].try_into()?);
    let ack = u64::from_be_bytes(packet[9..17].try_into()?);
    ensure!(
        (packet[0] == 0 && seq == 0 && packet.len() == HEADER)
            || (packet[0] == 1 && seq > 0 && packet.len() > HEADER),
        "Invalid Worker transport frame"
    );
    Ok((seq, ack, packet.slice(HEADER..)))
}

pub fn wrap(stream: WebRTCStream, addr: SocketAddr) -> (Stream, Handle) {
    let (app, bridge) = tokio::io::duplex(128 * 1024);
    let (mut input, mut output) = tokio::io::split(bridge);
    let failure = Arc::new(Mutex::new(None));
    let (commands, rx) = mpsc::channel(2);
    let (stopped, closed) = watch::channel(false);
    let bytes = Arc::new(AtomicU64::new(0));
    let handle = Handle {
        commands,
        stopped: closed,
        bytes: bytes.clone(),
    };
    let (events, events_rx) = mpsc::channel(128);
    let (outgoing, mut data) = mpsc::channel::<Bytes>(8);
    let (delivery, mut incoming) = mpsc::channel::<(u64, Bytes)>(8);
    let done = events.clone();
    let reader = tokio::spawn(async move {
        loop {
            let mut chunk = vec![0; CHUNK];
            match input.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    chunk.truncate(n);
                    if outgoing.send(chunk.into()).await.is_err() {
                        return;
                    }
                }
            }
        }
        let _ = done.send(Event::End).await;
    });
    let done = events.clone();
    let writer = tokio::spawn(async move {
        while let Some((seq, chunk)) = incoming.recv().await {
            if output.write_all(&chunk).await.is_err() {
                let _ = done.send(Event::End).await;
                return;
            }
            if done.send(Event::Delivered(seq)).await.is_err() {
                return;
            }
        }
    });
    let reason = failure.clone();
    tokio::spawn(async move {
        let result = run(stream, rx, events, events_rx, &mut data, delivery, bytes).await;
        if let Err(e) = result {
            *reason.lock().unwrap() = Some(e.to_string());
        }
        reader.abort();
        writer.abort();
        let _ = stopped.send(true);
    });
    (
        Stream::Tcp(FramedStream::from(
            Pipe {
                inner: app,
                failure,
            },
            addr,
        )),
        handle,
    )
}

async fn run(
    initial: WebRTCStream,
    mut commands: mpsc::Receiver<Command>,
    events: mpsc::Sender<Event>,
    mut incoming: mpsc::Receiver<Event>,
    outgoing: &mut mpsc::Receiver<Bytes>,
    delivery: mpsc::Sender<(u64, Bytes)>,
    bytes: Arc<AtomicU64>,
) -> ResultType<()> {
    let mut route = Route::new(1, initial, events.clone());
    let mut old: Option<Route> = None;
    let mut generation = 1;
    let mut tx_seq = 0;
    let mut rx_next = 1;
    let mut delivered = 0;
    let mut peer_ack = 0;
    let mut pending: BTreeMap<u64, Bytes> = BTreeMap::new();
    let mut waiting: BTreeMap<u64, Bytes> = BTreeMap::new();
    let mut pending_bytes = 0;
    let mut waiting_bytes = 0;
    let mut replay = VecDeque::<u64>::new();
    let mut handover: Option<(u64, Instant, oneshot::Sender<ResultType<()>>)> = None;
    let mut ack_dirty = true;
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        // Delivery never blocks processing peer ACKs or the opposite direction.
        while delivery.capacity() > 0 {
            let Some(chunk) = waiting.remove(&rx_next) else {
                break;
            };
            waiting_bytes -= chunk.len();
            delivery
                .try_send((rx_next, chunk))
                .map_err(|_| anyhow!("Desktop reader closed"))?;
            rx_next += 1;
        }
        while route.tx.capacity() > 0 {
            let Some(seq) = replay.pop_front() else {
                break;
            };
            if let Some(chunk) = pending.get(&seq) {
                route
                    .tx
                    .try_send(frame(seq, delivered, chunk))
                    .map_err(|_| anyhow!("DataChannel writer closed"))?;
            }
        }
        if ack_dirty && route.tx.capacity() > 0 {
            route
                .tx
                .try_send(frame(0, delivered, &[]))
                .map_err(|_| anyhow!("DataChannel writer closed"))?;
            ack_dirty = false;
        }
        tokio::select! {
            _=tick.tick()=>{
                if handover.as_ref().is_some_and(|(_,start,_)|start.elapsed()>Duration::from_secs(20)) {
                    // The established path is retained until the new path acknowledges
                    // the handover boundary. A failed handover never silently resumes it.
                    bail!("Worker DataChannel handover timed out");
                }
                if handover.is_some(){ack_dirty=true;}
            },
            command=commands.recv()=>match command {
                Some(Command::Fail(reason))=>bail!(reason),
                Some(Command::Replace(stream,ready))=>{
                    if handover.is_some() {
                        stream.close_detached();let _=ready.send(Err(anyhow!("Handover already in progress")));continue;
                    }
                    generation+=1;
                    let next=Route::new(generation,stream,events.clone());
                    old=Some(std::mem::replace(&mut route,next));
                    replay=pending.keys().copied().collect();
                    handover=Some((tx_seq,Instant::now(),ready));ack_dirty=true;
                }
                None=>return Ok(()),
            },
            data=outgoing.recv(), if pending_bytes+CHUNK<=WINDOW && replay.is_empty() && route.tx.capacity()>0 =>match data {
                Some(chunk)=>{
                    tx_seq+=1;pending_bytes+=chunk.len();bytes.fetch_add(chunk.len() as u64,Ordering::Relaxed);
                    route.tx.try_send(frame(tx_seq,delivered,&chunk)).map_err(|_|anyhow!("DataChannel writer closed"))?;
                    pending.insert(tx_seq,chunk);
                },
                None=>return Ok(()),
            },
            event=incoming.recv()=>match event {
                Some(Event::End)|None=>return Ok(()),
                Some(Event::Broken(id,why))=>{
                    if id==route.id {bail!(why);}
                    // All unacknowledged bytes are already queued on the replacement.
                    if old.as_ref().is_some_and(|r|r.id==id){old=None;}
                },
                Some(Event::Delivered(seq))=>{ensure!(seq==delivered+1,"Worker delivery order violated");delivered=seq;ack_dirty=true;},
                Some(Event::Packet(id,packet))=>{
                    if id!=route.id && !old.as_ref().is_some_and(|r|r.id==id){continue;}
                    let (seq,ack,chunk)=parse(packet)?;
                    ensure!(ack<=tx_seq,"Worker acknowledgement exceeds sent data");
                    if ack>peer_ack {
                        peer_ack=ack;
                        while let Some((&first,_))=pending.first_key_value() {
                            if first>ack {break;}
                            if let Some(chunk)=pending.remove(&first){pending_bytes-=chunk.len();}
                        }
                    }
                    if id==route.id && handover.as_ref().is_some_and(|(barrier,_,_)|ack>=*barrier) {
                        old=None;
                        if let Some((_,_,ready))=handover.take(){let _=ready.send(Ok(()));}
                    }
                    if seq>0 {
                        if seq>=rx_next && !waiting.contains_key(&seq) {
                            ensure!(seq-rx_next<512 && waiting_bytes+chunk.len()<=WINDOW,"Worker receive window exceeded");
                            waiting_bytes+=chunk.len();bytes.fetch_add(chunk.len() as u64,Ordering::Relaxed);
                            waiting.insert(seq,chunk);
                        } else {ack_dirty=true;}
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    async fn pair() -> (WebRTCStream, WebRTCStream) {
        pair_with_ice(r#"[{"urls":["stun:stun.cloudflare.com:3478"]}]"#, false).await
    }
    async fn pair_with_ice(ice: &str, relay: bool) -> (WebRTCStream, WebRTCStream) {
        let _ = hbb_common::env_logger::try_init();
        let mut a = WebRTCStream::new_with_ice_servers("", relay, 35000, ice)
            .await
            .unwrap();
        let mut b = WebRTCStream::new_with_ice_servers(a.local_endpoint(), relay, 35000, ice)
            .await
            .unwrap();
        a.set_remote_endpoint(b.local_endpoint()).await.unwrap();
        let mut ai = a.take_local_ice_rx().unwrap();
        let mut bi = b.take_local_ice_rx().unwrap();
        let ac = a.clone();
        let bc = b.clone();
        tokio::spawn(async move {
            while let Some(c) = ai.recv().await {
                let _ = bc.add_remote_ice_candidate(&c).await;
            }
        });
        tokio::spawn(async move {
            while let Some(c) = bi.recv().await {
                let _ = ac.add_remote_ice_candidate(&c).await;
            }
        });
        tokio::try_join!(a.wait_connected(35000), b.wait_connected(35000)).unwrap();
        (a, b)
    }
    #[test]
    fn rejects_malformed_transport_frames() {
        assert!(parse(Bytes::from_static(b"short")).is_err());
        assert!(parse(frame(1, 0, &[]).into()).is_err());
        let (seq, ack, data) = parse(frame(9, 8, b"payload").into()).unwrap();
        assert_eq!((seq, ack, data.as_ref()), (9, 8, b"payload".as_slice()));
    }
    #[tokio::test]
    async fn active_bidirectional_transfer_survives_repeated_path_replacement() {
        tokio::time::timeout(Duration::from_secs(120), async {
            let (a, b) = if let Ok(path) = std::env::var("CF_TEST_ICE_FILE") {
                let ice = std::fs::read_to_string(path).unwrap();
                let (a, b) = pair_with_ice(&ice, true).await;
                assert_eq!(a.is_relayed().await, Some(true));
                assert_eq!(b.is_relayed().await, Some(true));
                (a, b)
            } else {
                pair().await
            };
            let (mut a, ha) = wrap(a, "127.0.0.1:0".parse().unwrap());
            let (mut b, hb) = wrap(b, "127.0.0.1:0".parse().unwrap());
            let sent = Arc::new(AtomicU64::new(0));
            let progress = sent.clone();
            let client = tokio::spawn(async move {
                for n in 0..1200u32 {
                    let mut data = vec![(n % 251) as u8; 65537];
                    data[..4].copy_from_slice(&n.to_be_bytes());
                    a.send_raw(data.clone()).await.unwrap();
                    let reply = a.next_timeout(15000).await.unwrap().unwrap();
                    assert_eq!(
                        reply.as_ref(),
                        data.as_slice(),
                        "duplicated, missing or reordered payload {n}"
                    );
                    progress.store(n as u64 + 1, Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                a
            });
            let host = tokio::spawn(async move {
                for _ in 0..1200 {
                    let data = b.next_timeout(15000).await.unwrap().unwrap();
                    b.send_raw(data.to_vec()).await.unwrap();
                }
                b
            });
            for boundary in [30, 250, 500] {
                while sent.load(Ordering::Relaxed) < boundary {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                let (na, nb) = pair().await;
                tokio::try_join!(ha.replace(na), hb.replace(nb)).unwrap();
            }
            let (a, b) = tokio::try_join!(client, host).unwrap();
            assert_eq!(sent.load(Ordering::Relaxed), 1200);
            assert!(ha.bytes() > 78_000_000 && hb.bytes() > 78_000_000);
            drop((a, b));
        })
        .await
        .unwrap();
    }
}
