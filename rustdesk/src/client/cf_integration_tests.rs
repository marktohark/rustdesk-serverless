//! Opt-in integration check against the operator's own configured Windows host.
use super::*;
use base::fs;
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
#[ignore = "requires CF_TEST_CREDENTIALS and an authorized Windows test fixture"]
async fn cf_windows_native_transfer() -> ResultType<()> {
    let _ = hbb_common::env_logger::try_init();
    let credentials: serde_json::Value = serde_json::from_slice(&std::fs::read(
        std::env::var("CF_TEST_CREDENTIALS")?,
    )?)?;
    Config::set_option("cf-worker-url".into(), credentials["worker_url"].as_str().unwrap().into());
    Config::set_option("cf-worker-token".into(), credentials["client_token"].as_str().unwrap().into());
    let peer = std::env::var("CF_TEST_PEER")?;
    let fixture = std::env::var("CF_TEST_FIXTURE")?;
    let expected = std::fs::read(std::env::var("CF_TEST_EXPECTED")?)?;
    let changes = Arc::new(AtomicUsize::new(0));
    let changed = changes.clone();
    let (mut stream, identity, root, direct) = crate::cf_backend::connect(&peer, Box::new(move |direct| {
        changed.fetch_add(1, Ordering::SeqCst);
        println!("HANDOVER direct={direct}");
    })).await?;
    println!("CONNECTED direct={direct}");
    Client::secure_connection(&peer, identity, &root, &mut stream).await?;
    assert!(stream.is_secured());
    let mut logged_in = false;
    let mut received = Vec::new();
    let started = tokio::time::Instant::now();
    loop {
        let bytes = timeout(60000, stream.next()).await?
            .ok_or_else(|| anyhow!("Session ended before transfer completed"))??;
        let message = Message::parse_from_bytes(&bytes)?;
        match message.union {
            Some(message::Union::Hash(hash)) => {
                let mut password = Sha256::new();
                password.update(credentials["windows_test_password"].as_str().unwrap().as_bytes());
                password.update(&hash.salt);
                let mut challenge = Sha256::new();
                challenge.update(password.finalize());
                challenge.update(&hash.challenge);
                let mut login = LoginRequest {
                    username: peer.clone(), password: challenge.finalize().to_vec().into(),
                    my_id: Config::get_id(), my_name: "CF integration test".into(),
                    my_platform: "Mac OS".into(), version: crate::VERSION.into(),
                    session_id: 932471, ..Default::default()
                };
                login.set_file_transfer(FileTransfer { dir: "C:\\rustdesk-cf-work\\test-files".into(), ..Default::default() });
                let mut request = Message::new(); request.set_login_request(login);
                stream.send(&request).await?;
            }
            Some(message::Union::LoginResponse(response)) => match response.union {
                Some(login_response::Union::PeerInfo(_)) => {
                    assert!(!logged_in, "Unexpected second login during migration");
                    logged_in = true;
                    stream.send(&fs::new_send(9031, fs::JobType::Generic, fixture.clone(), 0, false)).await?;
                    println!("AUTHENTICATED; native file transfer requested");
                }
                Some(login_response::Union::Error(error)) => bail!("Login failed: {error}"),
                _ => bail!("Invalid login response"),
            },
            Some(message::Union::TestDelay(delay)) => {
                let mut reply = Message::new(); reply.set_test_delay(delay); stream.send(&reply).await?;
            }
            Some(message::Union::FileResponse(response)) => match response.union {
                Some(file_response::Union::Digest(d)) => {
                    let mut confirm = FileTransferSendConfirmRequest { id:d.id, file_num:d.file_num, ..Default::default() };
                    confirm.set_offset_blk(0);
                    stream.send(&fs::new_send_confirm(confirm)).await?;
                }
                Some(file_response::Union::Block(block)) if block.id == 9031 => {
                    if block.compressed {received.extend_from_slice(&hbb_common::compress::decompress(&block.data));}
                    else {received.extend_from_slice(&block.data);}
                    assert!(received.len() <= expected.len());
                    if received.len() == block.data.len() {println!("TRANSFER_STARTED");}
                    if let Ok(ms) = std::env::var("CF_TEST_READ_DELAY_MS") {
                        tokio::time::sleep(Duration::from_millis(ms.parse()?)).await;
                    }
                }
                Some(file_response::Union::Done(done)) if done.id == 9031 => break,
                Some(file_response::Union::Error(e)) if e.id == 9031 => bail!("Native transfer failed: {}",e.error),
                _ => {},
            },
            _ => {},
        }
    }
    assert!(logged_in);
    assert_eq!(received.len(), expected.len());
    assert!(received == expected, "Native file transfer changed bytes");
    let minimum: usize = std::env::var("CF_TEST_MIN_HANDOVERS").unwrap_or_else(|_| "0".into()).parse()?;
    assert!(changes.load(Ordering::SeqCst) >= minimum);
    println!("PASS: {} bytes exact, {} handovers, {:.1}s, one authenticated session", received.len(), changes.load(Ordering::SeqCst),started.elapsed().as_secs_f64());
    if std::env::var_os("CF_TEST_UPLOAD").is_some() {
        let data = &expected[..expected.len().min(8 * 1024 * 1024)];
        stream.send(&fs::new_receive(9032, "C:\\rustdesk-cf-work\\test-files".into(), 0,
            vec![FileEntry { name:"cf-native-upload.bin".into(), entry_type:FileType::File.into(), size:data.len() as u64, ..Default::default() }], data.len() as u64)).await?;
        for chunk in data.chunks(128 * 1024) {
            let mut response=FileResponse::new();
            response.set_block(FileTransferBlock {id:9032, data:chunk.to_vec().into(), ..Default::default()});
            let mut request=Message::new();request.set_file_response(response);stream.send(&request).await?;
        }
        stream.send(&fs::new_done(9032, 0)).await?;
        loop {
            let bytes=timeout(30000, stream.next()).await?.ok_or_else(||anyhow!("Upload connection ended"))??;
            match Message::parse_from_bytes(&bytes)?.union {
                Some(message::Union::FileResponse(response))=>match response.union {
                    Some(file_response::Union::Done(d)) if d.id==9032=>break,
                    Some(file_response::Union::Error(e)) if e.id==9032=>bail!("Upload failed: {}", e.error),
                    _=>{},
                },
                Some(message::Union::TestDelay(d))=>{let mut reply=Message::new();reply.set_test_delay(d);stream.send(&reply).await?;},
                _=>{},
            }
        }
        println!("UPLOAD_CONFIRMED: {} bytes; verify remote fixture hash separately",data.len());
    }
    drop(stream);
    Ok(())
}
