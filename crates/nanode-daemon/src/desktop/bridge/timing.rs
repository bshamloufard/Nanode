//! How long the web bridge takes to carry the screen to a viewer. An ignored
//! test that prints its numbers:
//!
//! `cargo test --release -p nanode-daemon bridge::timing -- --ignored --nocapture`

use std::time::{Duration, Instant};

use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as Sent;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::tests::{SEGMENT, bridge};
use super::*;

/// What the VNC server sends: far more than any screen, in the size of its
/// own writes.
const BYTES: usize = 512 * 1024 * 1024;
const WRITE: usize = 32 * 1024;

const ROUNDS: usize = 5;

/// A VNC server that takes any password and then only sends.
async fn screen(listener: TcpListener) {
    while let Ok((mut s, _)) = listener.accept().await {
        tokio::spawn(async move {
            s.write_all(b"RFB 003.008\n").await.expect("version");
            let mut version = [0u8; 12];
            s.read_exact(&mut version).await.expect("version");
            s.write_all(&[1, 2]).await.expect("types");
            s.read_u8().await.expect("type");
            s.write_all(&[7; 16]).await.expect("challenge");
            let mut answer = [0u8; 16];
            s.read_exact(&mut answer).await.expect("answer");
            s.write_all(&0u32.to_be_bytes()).await.expect("result");
            s.read_u8().await.expect("ClientInit");
            let part = vec![0x5a; WRITE];
            for _ in 0..BYTES / WRITE {
                s.write_all(&part).await.expect("pixels");
            }
            // Until the viewer is gone.
            let _ = s.read_u8().await;
        });
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "prints timings; run it by name, in release"]
async fn a_screen_of_many_bytes() {
    let vnc = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let vnc_addr = vnc.local_addr().expect("addr");
    tokio::spawn(screen(vnc));
    let web = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = web.local_addr().expect("addr");
    web.set_nonblocking(true).expect("nonblocking");
    // One thread, as in the bridge itself.
    let used = std::sync::Arc::new(std::sync::Mutex::new(Duration::ZERO));
    let clock = used.clone();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let mut bridge = bridge(PathBuf::from("/nonexistent"));
        Arc::get_mut(&mut bridge).expect("alone").vnc = vnc_addr;
        runtime.block_on(async move {
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    *clock.lock().expect("lock") = thread_time();
                }
            });
            let listener = tokio::net::TcpListener::from_std(web).expect("listener");
            axum::serve(crate::forwarder::without_nagle(listener), router(bridge)).await
        })
    });
    let (mut took, mut busy) = (Vec::new(), Vec::new());
    for _ in 0..ROUNDS {
        let mut request = format!("ws://{addr}/{SEGMENT}/websockify")
            .into_client_request()
            .expect("request");
        request
            .headers_mut()
            .insert("sec-websocket-protocol", HeaderValue::from_static("binary"));
        let (mut ws, _) = tokio_tungstenite::connect_async(request).await.expect("connect");
        let mut opening = 0;
        for (send, expect) in [(&b""[..], 12), (b"RFB 003.008\n", 14), (&[1], 18)] {
            if !send.is_empty() {
                ws.send(Sent::Binary(send.to_vec().into())).await.expect("send");
            }
            while opening < expect {
                opening += ws.next().await.expect("open").expect("message").len();
            }
        }
        let (started, before) = (Instant::now(), *used.lock().expect("lock"));
        ws.send(Sent::Binary(vec![1].into())).await.expect("ClientInit");
        let mut got = 0;
        while got < BYTES {
            got += ws.next().await.expect("open").expect("message").len();
        }
        took.push(started.elapsed());
        busy.push(*used.lock().expect("lock") - before);
        ws.close(None).await.expect("close");
    }
    took.sort_unstable();
    busy.sort_unstable();
    println!(
        "bridge: 512 MiB of screen take {:.0} ms, {:.0} ms of the bridge's processor time",
        took[ROUNDS / 2].as_secs_f64() * 1e3,
        busy[ROUNDS / 2].as_secs_f64() * 1e3
    );
}

/// The processor time of the thread that asks.
fn thread_time() -> Duration {
    let stat = std::fs::read_to_string("/proc/thread-self/schedstat").expect("schedstat");
    let nanoseconds = stat.split(' ').next().expect("a time").parse();
    Duration::from_nanos(nanoseconds.expect("a number"))
}
