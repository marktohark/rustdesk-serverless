//! Private Worker signaling. This path never calls an hbbs or hbbr fallback.
use base::config::keys::{OPTION_CF_WORKER_TOKEN, OPTION_CF_WORKER_URL};
use hbb_common::{
    anyhow::{anyhow, bail, Context},
    config::Config,
    futures::{SinkExt, StreamExt},
    log,
    sodiumoxide::crypto::sign,
    tokio::{
        self,
        sync::mpsc,
        time::{timeout, Duration},
    },
    tokio_tungstenite::{
        self,
        tungstenite::{client::IntoClientRequest, Message},
    },
    webrtc::WebRTCStream,
    ResultType, Stream,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

const SETUP_SECONDS: u64 = 35;
type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub fn note_audio_playback(samples: usize) {
    if enabled() {
        hbb_common::throttled_log!(
            Duration::from_secs(60),
            debug,
            "Worker audio decoded and queued for playback: {} samples",
            samples
        );
    }
}

pub fn enabled() -> bool {
    !Config::get_option(OPTION_CF_WORKER_URL).trim().is_empty()
}

fn endpoint(base: &str, role: &str, id: &str) -> ResultType<String> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    {
        bail!("Worker mode requires a device ID (IP/domain connections are disabled)");
    }
    let mut url = url::Url::parse(base.trim()).context("Invalid Worker URL")?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        bail!("Worker URL must be an HTTPS origin, without credentials, path or query");
    }
    url.set_scheme("wss")
        .map_err(|_| anyhow!("Invalid Worker URL scheme"))?;
    url.set_path(&format!("/v1/{role}/{id}"));
    Ok(url.into())
}

fn api_endpoint(base: &str, path: &str) -> ResultType<url::Url> {
    let mut url = url::Url::parse(&endpoint(base, "connect", "status")?)?;
    url.set_scheme("https")
        .map_err(|_| anyhow!("Invalid Worker URL"))?;
    url.set_path(path);
    Ok(url)
}

pub async fn query_online(ids: &[String]) -> ResultType<Vec<String>> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()?;
    let base = Config::get_option(OPTION_CF_WORKER_URL);
    let token = Config::get_option(OPTION_CF_WORKER_TOKEN);
    let mut online = Vec::new();
    for ids in ids.chunks(256) {
        let valid: Vec<_> = ids
            .iter()
            .filter(|id| endpoint(&base, "connect", id).is_ok())
            .collect();
        if valid.is_empty() {
            continue;
        }
        let response: Value = client
            .post(api_endpoint(&base, "/v1/status")?)
            .bearer_auth(&token)
            .json(&json!({"ids":valid}))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let result: Vec<String> = serde_json::from_value(response["online"].clone())?;
        online.extend(result.into_iter().filter(|id| ids.contains(id)));
    }
    Ok(online)
}

pub async fn claim_id(id: &str) -> ResultType<()> {
    let mut ws = socket("device", id).await?;
    if receive(&mut ws).await?["type"] != "registered" {
        bail!("Worker ID registration failed");
    }
    ws.close(None).await?;
    Ok(())
}

async fn socket(role: &str, id: &str) -> ResultType<Socket> {
    let token = Config::get_option(OPTION_CF_WORKER_TOKEN);
    if token.is_empty() {
        bail!("Worker access token is missing");
    }
    let url = endpoint(&Config::get_option(OPTION_CF_WORKER_URL), role, id)?;
    let mut request = url.into_client_request()?;
    request
        .headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse()?);
    if role == "device" {
        let (sk, pk) = Config::get_key_pair();
        let sk = sign::SecretKey::from_slice(&sk)
            .ok_or_else(|| anyhow!("Device identity key unavailable"))?;
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)?
            .as_secs()
            .to_string();
        let proof = sign::sign_detached(format!("rustdesk-cf-v1:{id}:{ts}").as_bytes(), &sk);
        request
            .headers_mut()
            .insert("X-Device-Key", crate::encode64(pk).parse()?);
        request.headers_mut().insert("X-Device-Time", ts.parse()?);
        request
            .headers_mut()
            .insert("X-Device-Proof", crate::encode64(proof.as_ref()).parse()?);
    }
    // Do not include the request (Authorization) in errors or logs.
    let (ws, _) = timeout(
        Duration::from_secs(15),
        tokio_tungstenite::connect_async(request),
    )
    .await
    .context("Worker connection timed out; no relay fallback")?
    .map_err(|e| match e {
        tokio_tungstenite::tungstenite::Error::Http(r) => anyhow!(
            "Worker connection rejected (HTTP {}); check URL, token and remote device",
            r.status()
        ),
        _ => anyhow!("Worker TLS/WebSocket connection failed; no relay fallback"),
    })?;
    Ok(ws)
}

fn text<'a>(v: &'a Value, key: &str) -> ResultType<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("Worker response is missing {key}"))
}

async fn receive(ws: &mut Socket) -> ResultType<Value> {
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(t))) if t == "pong" => return Ok(json!({"type":"pong"})),
            Some(Ok(Message::Text(t))) => {
                if t.len() > 65536 {
                    bail!("Worker signaling message too large");
                }
                let v: Value = serde_json::from_str(&t)?;
                if v["type"] == "error" && v.get("sid").is_none() {
                    bail!(
                        "Worker: {}",
                        v["error"].as_str().unwrap_or("signaling error")
                    );
                }
                return Ok(v);
            }
            Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => continue,
            _ => bail!("Worker signaling disconnected; no relay fallback"),
        }
    }
}

async fn new_stream(sdp: &str, ice: &Value) -> ResultType<WebRTCStream> {
    let relay = ice["relay"]
        .as_bool()
        .ok_or_else(|| anyhow!("Worker ICE policy missing"))?;
    WebRTCStream::new_with_ice_servers(
        sdp,
        relay,
        SETUP_SECONDS * 1000,
        &ice["iceServers"].to_string(),
    )
    .await
}

// The stream has no Drop. Keep cleanup armed until ownership reaches Stream::WebRTC.
struct Pending(Option<WebRTCStream>);
impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(s) = self.0.take() {
            s.close_detached();
        }
    }
}
impl Pending {
    fn take(&mut self) -> ResultType<WebRTCStream> {
        self.0
            .take()
            .ok_or_else(|| anyhow!("WebRTC stream already handed off"))
    }
}

struct LiveSession {
    secret: Vec<u8>,
    transport: crate::cf_transport::Handle,
}
lazy_static::lazy_static! {
    static ref LIVE: Arc<Mutex<HashMap<String,LiveSession>>> = Arc::new(Mutex::new(HashMap::new()));
}

pub async fn connect(
    peer: &str,
    route_changed: Box<dyn Fn(bool) + Send>,
) -> ResultType<(Stream, Vec<u8>, String, bool)> {
    timeout(
        Duration::from_secs(SETUP_SECONDS + 10),
        connect_inner(peer, route_changed),
    )
    .await
    .context("Worker/WebRTC connection timed out; no relay fallback")?
}

#[derive(Debug)]
struct IceUnavailable;
impl std::fmt::Display for IceUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cloudflare ICE servers produced no usable network candidates; no relay fallback")
    }
}
impl std::error::Error for IceUnavailable {}

async fn negotiate(peer: &str, resume: Option<&str>) -> ResultType<(WebRTCStream, Value)> {
    for attempt in 0..4 {
        match negotiate_once(peer, resume).await {
            Err(error) if error.is::<IceUnavailable>() && attempt < 3 => {
                log::warn!("Cloudflare ICE allocation unavailable; retrying the same Worker ({}/4)", attempt + 2);
            }
            result => return result,
        }
    }
    Err(IceUnavailable.into())
}

async fn negotiate_once(peer: &str, resume: Option<&str>) -> ResultType<(WebRTCStream, Value)> {
    let mut ws = socket("connect", peer).await?;
    let ready = receive(&mut ws).await?;
    if ready["type"] != "ready" {
        bail!("Unexpected Worker handshake");
    }
    let identity = hbb_common::base64::decode(text(&ready, "signedId")?)?;
    let root_key = text(&ready, "rootKey")?.to_owned();
    if identity.is_empty() || hbb_common::base64::decode(&root_key)?.len() != 32 {
        bail!("Invalid Worker peer identity");
    }
    let mut stream = new_stream("", &ready).await?;
    let mut guard = Pending(Some(stream.clone()));
    let mut local = stream
        .take_local_ice_rx()
        .ok_or_else(|| anyhow!("ICE receiver unavailable"))?;
    ws.send(Message::Text(
        json!({"type":"offer","sdp":stream.local_endpoint(),"resume":resume})
            .to_string()
            .into(),
    ))
    .await?;
    let connected_stream = stream.clone();
    let wait = stream.wait_connected(SETUP_SECONDS * 1000);
    tokio::pin!(wait);
    let mut local_open = true;
    let mut local_seen = false;
    loop {
        tokio::select! {
            result = &mut wait => { result?; break; }
            candidate = local.recv(), if local_open => match candidate {
                Some(c) => { local_seen=true; ws.send(Message::Text(json!({"type":"ice","candidate":c}).to_string().into())).await?; }
                None if !local_seen => return Err(IceUnavailable.into()),
                None => local_open=false,
            },
            message = receive(&mut ws) => {
                let message = message?;
                match message["type"].as_str() {
                    Some("answer") => connected_stream.set_remote_endpoint(text(&message,"sdp")?).await?,
                    Some("ice") => connected_stream.add_remote_ice_candidate(text(&message,"candidate")?).await?,
                    Some("error") if message["code"] == "ice-unavailable" => return Err(IceUnavailable.into()),
                    Some("error") => bail!("Worker: {}; no relay fallback", message["error"].as_str().unwrap_or("remote connection failed")),
                    _ => bail!("Unexpected Worker signaling response"),
                }
            }
        }
    }
    // Signaling is needed only for setup. Closing it must not end the desktop session.
    let _ = ws.close(None).await;
    Ok((guard.take()?, ready))
}

async fn hello(stream: &mut WebRTCStream, secret: &[u8]) -> ResultType<()> {
    stream
        .send_raw(
            json!({"version":1,"secret":crate::encode64(secret)})
                .to_string()
                .into_bytes(),
        )
        .await?;
    let reply = stream
        .next_timeout(10000)
        .await
        .ok_or_else(|| anyhow!("Worker transport handshake timed out"))??;
    if reply.as_ref() != b"rustdesk-cf-transport-v1" {
        bail!("Worker transport version mismatch");
    }
    Ok(())
}

async fn connect_inner(
    peer: &str,
    route_changed: Box<dyn Fn(bool) + Send>,
) -> ResultType<(Stream, Vec<u8>, String, bool)> {
    let (mut raw, ready) = negotiate(peer, None).await?;
    let mut cleanup = Pending(Some(raw.clone()));
    let secret = hbb_common::sodiumoxide::randombytes::randombytes(32);
    hello(&mut raw, &secret).await?;
    let direct = !raw.is_relayed().await.unwrap_or(true);
    let identity = hbb_common::base64::decode(text(&ready, "signedId")?)?;
    let root = text(&ready, "rootKey")?.to_owned();
    let (stream, handle) = crate::cf_transport::wrap(cleanup.take()?, "0.0.0.0:0".parse()?);
    let peer = peer.to_owned();
    tokio::spawn(async move {
        maintain(peer, ready, secret, handle, route_changed).await;
    });
    Ok((stream, identity, root, direct))
}

async fn maintain(
    peer: String,
    mut ready: Value,
    secret: Vec<u8>,
    handle: crate::cf_transport::Handle,
    route_changed: Box<dyn Fn(bool) + Send>,
) {
    let sid = ready["sid"].as_str().unwrap_or_default().to_owned();
    let configured = (
        Config::get_option(OPTION_CF_WORKER_URL),
        Config::get_option(OPTION_CF_WORKER_TOKEN),
    );
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
    {
        Ok(c) => c,
        Err(_) => {
            handle.fail("Worker policy client unavailable").await;
            return;
        }
    };
    let mut established = tokio::time::Instant::now();
    let mut relay_bytes = 0u64;
    let mut last_bytes = 0u64;
    let mut month = chrono::Utc::now().format("%Y-%m").to_string();
    let mut tick = tokio::time::interval(Duration::from_secs(30));
    tick.tick().await;
    loop {
        tick.tick().await;
        if handle.stopped() {
            return;
        }
        if configured
            != (
                Config::get_option(OPTION_CF_WORKER_URL),
                Config::get_option(OPTION_CF_WORKER_TOKEN),
            )
        {
            handle
                .fail("Worker configuration changed; reconnect required")
                .await;
            return;
        }
        let current = ready["relay"].as_bool().unwrap_or(false);
        let now_month = chrono::Utc::now().format("%Y-%m").to_string();
        if now_month != month {
            month = now_month;
            relay_bytes = 0;
        }
        let count = handle.bytes();
        if current {
            relay_bytes = relay_bytes.saturating_add(count.saturating_sub(last_bytes));
        }
        last_bytes = count;
        let policy = async {
            let response = client
                .post(api_endpoint(&configured.0, "/v1/policy")?)
                .bearer_auth(&configured.1)
                .json(&json!({"session":sid,"bytes":relay_bytes}))
                .send()
                .await?
                .error_for_status()?;
            Ok::<Value, hbb_common::anyhow::Error>(response.json().await?)
        }
        .await;
        let relay = policy
            .as_ref()
            .ok()
            .and_then(|p| p["relay"].as_bool())
            .unwrap_or(false);
        let ttl = ready["expiresIn"].as_u64().unwrap_or(3600).max(120);
        // Once a session moves to direct, keep it there. New sessions prefer TURN.
        let renew = current && established.elapsed().as_secs() >= ttl.saturating_sub(120).max(60);
        if current && (!relay || renew) {
            let replacement = timeout(Duration::from_secs(SETUP_SECONDS + 10), async {
                let (mut next, info) = negotiate(&peer, Some(&sid)).await?;
                let mut guard = Pending(Some(next.clone()));
                if info["signedId"] != ready["signedId"] || info["rootKey"] != ready["rootKey"] {
                    bail!("Worker peer identity changed during handover");
                }
                // If accounting is unavailable, do not allow another paid route.
                if !relay && info["relay"] != false {
                    bail!("Worker usage policy unavailable; relay stopped");
                }
                hello(&mut next, &secret).await?;
                handle.replace(guard.take()?).await?;
                Ok::<_, hbb_common::anyhow::Error>(info)
            })
            .await;
            match replacement {
                Ok(Ok(info)) => {
                    if current {
                        let count = handle.bytes();
                        relay_bytes = relay_bytes.saturating_add(count.saturating_sub(last_bytes));
                        last_bytes = count;
                    }
                    route_changed(info["relay"] == false);
                    ready = info;
                    established = tokio::time::Instant::now();
                    log::info!(
                        "Worker DataChannel handover complete; relay={}",
                        ready["relay"]
                    );
                }
                _ => {
                    handle
                        .fail("Worker route renewal / direct handover failed; no relay fallback")
                        .await;
                    return;
                }
            }
        }
    }
}

pub async fn listen(server: crate::server::ServerPtr) -> ResultType<()> {
    let configured = (
        Config::get_option(OPTION_CF_WORKER_URL),
        Config::get_option(OPTION_CF_WORKER_TOKEN),
    );
    let registered_id = Config::get_id();
    let mut ws = socket("device", &registered_id).await?;
    let registered = receive(&mut ws).await?;
    if registered["type"] != "registered" {
        bail!("Worker device registration failed");
    }
    Config::update_backend_online("Cloudflare Worker", true);
    log::info!("Worker device registered; legacy rendezvous disabled");
    let (out_tx, mut out_rx) = mpsc::channel::<Value>(256);
    let (done_tx, mut done_rx) = mpsc::channel::<String>(32);
    let mut sessions: HashMap<String, mpsc::Sender<Value>> = HashMap::new();
    let mut heartbeat = tokio::time::interval(Duration::from_secs(25));
    let mut config_check = tokio::time::interval(Duration::from_secs(1));
    let mut last_received = tokio::time::Instant::now();
    loop {
        tokio::select! {
            _ = config_check.tick() => {
                if last_received.elapsed()>Duration::from_secs(75) {bail!("Worker signaling heartbeat timed out");}
                if registered_id != Config::get_id() || configured != (Config::get_option(OPTION_CF_WORKER_URL),Config::get_option(OPTION_CF_WORKER_TOKEN)) || Config::get_option("stop-service") == "Y" {
                    let _ = ws.close(None).await;
                    return Ok(());
                }
            }
            _ = heartbeat.tick() => ws.send(Message::Text("ping".into())).await?,
            Some(sid) = done_rx.recv() => { sessions.remove(&sid); }
            Some(msg) = out_rx.recv() => ws.send(Message::Text(msg.to_string().into())).await?,
            msg = receive(&mut ws) => {
                let msg = msg?;
                last_received=tokio::time::Instant::now();
                if msg["type"]=="pong" {continue;}
                let sid = text(&msg,"sid")?.to_owned();
                match msg["type"].as_str() {
                    Some("offer") => {
                        if sessions.len() >= 16 || sessions.contains_key(&sid) {
                            ws.send(Message::Text(json!({"type":"error","sid":sid,"error":"Remote device is busy"}).to_string().into())).await?;
                            continue;
                        }
                        let (tx,rx)=mpsc::channel(128);
                        sessions.insert(sid.clone(),tx);
                        let (server,out,done)=(server.clone(),out_tx.clone(),done_tx.clone());
                        tokio::spawn(async move {
                            if let Err(e)=answer(server,&sid,msg,rx,out.clone()).await {
                                log::warn!("Worker incoming session failed: {}",e);
                                let code=if e.is::<IceUnavailable>() {"ice-unavailable"} else {"remote-failed"};
                                let _=out.send(json!({"type":"error","sid":sid,"code":code,"error":"Remote WebRTC connection failed"})).await;
                            }
                            let _=done.send(sid).await;
                        });
                    }
                    Some("ice") => { if let Some(tx)=sessions.get(&sid) { let _=tx.try_send(msg); } }
                    // Controller may close signaling immediately after ICE opens. The
                    // server owns the live DataChannel independently of this socket.
                    Some("error") => { sessions.remove(&sid); },
                    Some("done") => {},
                    _ => bail!("Invalid Worker device message"),
                }
            }
        }
    }
}

async fn answer(
    server: crate::server::ServerPtr,
    sid: &str,
    offer: Value,
    mut remote: mpsc::Receiver<Value>,
    out: mpsc::Sender<Value>,
) -> ResultType<()> {
    let mut stream = new_stream(text(&offer, "sdp")?, &offer["ice"]).await?;
    let mut guard = Pending(Some(stream.clone()));
    let mut local = stream
        .take_local_ice_rx()
        .ok_or_else(|| anyhow!("Duplicate Worker offer"))?;
    out.send(json!({"type":"answer","sid":sid,"sdp":stream.local_endpoint()}))
        .await?;
    let candidate_stream = stream.clone();
    {
        let wait = stream.wait_connected(SETUP_SECONDS * 1000);
        tokio::pin!(wait);
        let mut local_open = true;
        let mut local_seen = false;
        loop {
            tokio::select! {
                result=&mut wait => { result?; break; }
                c=local.recv(), if local_open => match c {
                    Some(c) => { local_seen=true; out.send(json!({"type":"ice","sid":sid,"candidate":c})).await?; }
                    None if !local_seen => return Err(IceUnavailable.into()),
                    None => local_open=false,
                },
                c=remote.recv() => match c {
                    Some(c) => candidate_stream.add_remote_ice_candidate(text(&c,"candidate")?).await?,
                    None => bail!("Worker signaling ended during setup"),
                }
            }
        }
    }
    let peer_ip: std::net::IpAddr = text(&offer, "peerIp")?
        .parse()
        .context("Worker returned an invalid peer address")?;
    let data = stream
        .next_timeout(10000)
        .await
        .ok_or_else(|| anyhow!("Worker transport handshake missing"))??;
    if data.len() > 1024 {
        bail!("Invalid Worker transport handshake");
    }
    let hello: Value = serde_json::from_slice(&data)?;
    let secret = hbb_common::base64::decode(text(&hello, "secret")?)?;
    if hello["version"] != 1 || secret.len() != 32 {
        bail!("Invalid Worker transport handshake");
    }
    let resume = offer["resume"].as_str();
    if let Some(previous) = resume {
        let handle = {
            let sessions = LIVE.lock().unwrap();
            let live = sessions
                .get(previous)
                .ok_or_else(|| anyhow!("Desktop session no longer exists"))?;
            if !hbb_common::sodiumoxide::utils::memcmp(&live.secret, &secret)
                || live.transport.stopped()
            {
                bail!("Worker session handover rejected");
            }
            live.transport.clone()
        };
        stream
            .send_raw(b"rustdesk-cf-transport-v1".to_vec())
            .await?;
        return handle.replace(guard.take()?).await;
    }
    {
        let mut sessions = LIVE.lock().unwrap();
        sessions.retain(|_, s| !s.transport.stopped());
        if sessions.len() >= 32 {
            bail!("Worker active session limit reached");
        }
    }
    stream
        .send_raw(b"rustdesk-cf-transport-v1".to_vec())
        .await?;
    // The trusted Worker supplies the public source address for admission and
    // existing IP whitelist checks; TURN allocation addresses are not peer identities.
    let addr = std::net::SocketAddr::new(peer_ip, 0);
    let (stream, transport) = crate::cf_transport::wrap(guard.take()?, addr);
    LIVE.lock()
        .unwrap()
        .insert(sid.to_owned(), LiveSession { secret, transport });
    let result = crate::server::create_tcp_connection(
        server,
        stream,
        addr,
        true,
        crate::server::ConnectionMeta::default(),
    )
    .await;
    LIVE.lock().unwrap().remove(sid);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn heartbeat_and_session_errors_are_distinct_from_global_failure() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            for message in [
                "pong",
                r#"{"type":"error","sid":"session","error":"one session failed"}"#,
                r#"{"type":"error","error":"global failure"}"#,
            ] {
                ws.send(Message::Text(message.into())).await.unwrap();
            }
        });
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}"))
            .await
            .unwrap();
        assert_eq!(receive(&mut ws).await.unwrap()["type"], "pong");
        assert_eq!(receive(&mut ws).await.unwrap()["sid"], "session");
        assert!(receive(&mut ws)
            .await
            .unwrap_err()
            .to_string()
            .contains("global failure"));
        server.await.unwrap();
    }

    #[test]
    fn worker_url_is_https_and_cannot_escape_the_signal_route() {
        assert_eq!(
            endpoint("https://example.workers.dev/", "connect", "123456").unwrap(),
            "wss://example.workers.dev/v1/connect/123456"
        );
        for base in [
            "http://example.com",
            "https://user:secret@example.com",
            "https://example.com/path",
            "https://example.com?token=x",
        ] {
            assert!(endpoint(base, "connect", "123").is_err());
        }
        for peer in ["192.168.1.2", "host:21118", "../device/123", ""] {
            assert!(endpoint("https://example.com", "connect", peer).is_err());
        }
    }
}
