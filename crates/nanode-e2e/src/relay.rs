//! A TCP relay in front of the control plane. Clients reach the control
//! plane through it, so a test can cut every client connection at once, as
//! a phone losing its network does, without touching the server.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// A running relay.
#[derive(Debug)]
pub struct Relay {
    addr: SocketAddr,
    cut: watch::Sender<u64>,
    cuts: Arc<AtomicU64>,
    held: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

impl Relay {
    /// Listens on a loopback port and forwards every connection to `upstream`.
    pub async fn start(upstream: SocketAddr) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (cut, cut_rx) = watch::channel(0u64);
        let held = Arc::new(AtomicBool::new(false));
        let task = tokio::spawn(accept_loop(listener, upstream, cut_rx, held.clone()));
        Ok(Self {
            addr,
            cut,
            cuts: Arc::new(AtomicU64::new(0)),
            held,
            task,
        })
    }

    /// Where clients connect.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Drops every connection open now, on both sides. New connections are
    /// relayed as before.
    pub fn cut_all(&self) {
        let n = self.cuts.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.cut.send(n);
    }

    /// While held, new connections are accepted and closed at once, as
    /// when the network is down.
    pub fn hold(&self) {
        self.held.store(true, Ordering::SeqCst);
    }

    /// Relays new connections again.
    pub fn release(&self) {
        self.held.store(false, Ordering::SeqCst);
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.cut_all();
        self.task.abort();
    }
}

async fn accept_loop(
    listener: TcpListener,
    upstream: SocketAddr,
    cut: watch::Receiver<u64>,
    held: Arc<AtomicBool>,
) {
    loop {
        let Ok((mut client, _)) = listener.accept().await else {
            continue;
        };
        if held.load(Ordering::SeqCst) {
            drop(client);
            continue;
        }
        let mut cut = cut.clone();
        cut.mark_unchanged();
        tokio::spawn(async move {
            let Ok(mut server) = TcpStream::connect(upstream).await else {
                return;
            };
            tokio::select! {
                _ = tokio::io::copy_bidirectional(&mut client, &mut server) => {}
                _ = cut.changed() => {}
            }
            // Dropping both streams closes them.
        });
    }
}
