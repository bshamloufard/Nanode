//! Serve an axum router on a local port and get its URL back.

use std::net::SocketAddr;

use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use url::Url;

/// Why a fake could not start.
#[derive(Debug, thiserror::Error)]
pub enum FakeError {
    /// Binding the port, temporary directories.
    #[error("fake could not start: {0}")]
    Io(#[from] std::io::Error),
    /// A URL that does not parse.
    #[error("fake built a bad URL: {0}")]
    Url(#[from] url::ParseError),
}

/// A router being served. Dropping it stops the server without waiting.
#[derive(Debug)]
pub struct Served {
    url: Url,
    addr: SocketAddr,
    stop: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
}

impl Served {
    /// `http://127.0.0.1:<port>/`.
    pub fn url(&self) -> &Url {
        &self.url
    }

    /// The bound address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// A receiver that turns `true` when the server is asked to stop; for
    /// handlers that must give up long waits.
    pub fn stopping(&self) -> watch::Receiver<bool> {
        self.stop.subscribe()
    }

    /// Stops accepting, lets requests in flight finish, and waits.
    pub async fn shutdown(mut self) {
        self.stop().await;
    }

    /// As [`Self::shutdown`], for a fake that owns its server and cannot
    /// give it away because it does something of its own when dropped.
    pub(crate) async fn stop(&mut self) {
        let _ = self.stop.send(true);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// Binds `addr` (use port 0 for any free port) and serves `router` on it.
pub async fn serve(router: axum::Router, addr: SocketAddr) -> std::io::Result<Served> {
    serve_listener(router, TcpListener::bind(addr).await?)
}

/// Binds `addr` for a fake that must know its own URL before it builds its
/// router; returns that URL, `http://<address>/`, with the listener for
/// [`serve_listener`].
pub(crate) async fn bind(addr: SocketAddr) -> std::io::Result<(TcpListener, Url)> {
    let listener = TcpListener::bind(addr).await?;
    let url = url_of(listener.local_addr()?)?;
    Ok((listener, url))
}

fn url_of(addr: SocketAddr) -> std::io::Result<Url> {
    Url::parse(&format!("http://{addr}/")).map_err(std::io::Error::other)
}

/// Serves `router` on a listener already bound, for a fake that must know
/// its own URL before it builds its router.
pub fn serve_listener(router: axum::Router, listener: TcpListener) -> std::io::Result<Served> {
    let addr = listener.local_addr()?;
    let url = url_of(addr)?;
    let (stop, mut rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        let shutdown = async move {
            let _ = rx.wait_for(|stop| *stop).await;
        };
        if let Err(e) = axum::serve(listener, router)
            .with_graceful_shutdown(shutdown)
            .await
        {
            tracing::warn!(error = %e, "fake server stopped with an error");
        }
    });
    Ok(Served {
        url,
        addr,
        stop,
        task: Some(task),
    })
}

/// [`serve`] on `127.0.0.1:0`.
pub async fn serve_local(router: axum::Router) -> std::io::Result<Served> {
    serve(router, SocketAddr::from(([127, 0, 0, 1], 0))).await
}
