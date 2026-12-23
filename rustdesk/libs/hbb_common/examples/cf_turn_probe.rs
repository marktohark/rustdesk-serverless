//! Exercise the actual RustDesk DataChannel framing over real TURN allocations.
//! Usage: cargo run -p hbb_common --features webrtc --example cf_turn_probe -- <ice-json-file>
use hbb_common::{anyhow::{anyhow, ensure}, tokio, webrtc::WebRTCStream, ResultType};

#[tokio::main]
async fn main() -> ResultType<()> {
    hbb_common::env_logger::init();
    let path=std::env::args().nth(1).ok_or_else(||anyhow!("ICE JSON file required"))?;
    let ice=std::fs::read_to_string(path)?;
    let mut a=WebRTCStream::new_with_ice_servers("",true,30000,&ice).await?;
    let mut b=WebRTCStream::new_with_ice_servers(a.local_endpoint(),true,30000,&ice).await?;
    a.set_remote_endpoint(b.local_endpoint()).await?;
    let mut ai=a.take_local_ice_rx().ok_or_else(||anyhow!("ICE receiver"))?;
    let mut bi=b.take_local_ice_rx().ok_or_else(||anyhow!("ICE receiver"))?;
    let ac=a.clone();let bc=b.clone();
    let at=tokio::spawn(async move{while let Some(c)=ai.recv().await {println!("offerer candidate received");bc.add_remote_ice_candidate(&c).await?;} Ok::<_,hbb_common::anyhow::Error>(())});
    let bt=tokio::spawn(async move{while let Some(c)=bi.recv().await {println!("answerer candidate received");ac.add_remote_ice_candidate(&c).await?;} Ok::<_,hbb_common::anyhow::Error>(())});
    let result=async {
        tokio::try_join!(a.wait_connected(30000),b.wait_connected(30000))?;
        ensure!(a.is_relayed().await == Some(true) && b.is_relayed().await == Some(true),"TURN was not selected");
        for size in [1usize,60000,60001,1024*1024] {
            let data:Vec<u8>=(0..size).map(|n|(n%251) as u8).collect();
            let start=std::time::Instant::now();
            let send=a.send_raw(data.clone());
            let read=b.next_timeout(15000);
            let (s,r)=tokio::join!(send,read);s?;
            ensure!(r.ok_or_else(||anyhow!("Receive timeout"))??.as_ref() == data.as_slice(),"DataChannel payload mismatch");
            b.send_raw(vec![42]).await?;
            ensure!(a.next_timeout(5000).await.ok_or_else(||anyhow!("Reply timeout"))??.as_ref() == &[42],"Reply mismatch");
            println!("PASS: relay-to-relay, {size} bytes, {:.1} ms round trip",start.elapsed().as_secs_f64()*1000.);
        }
        Ok::<_,hbb_common::anyhow::Error>(())
    }.await;
    println!("Setup/data result: {}", if result.is_ok() { "PASS" } else { "FAIL" });
    at.abort();bt.abort();a.close_detached();b.close_detached();
    result
}
