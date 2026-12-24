//! A small VNC client that speaks RFB over a WebSocket, as noVNC does.

use std::time::Duration;

use anyhow::{Context as _, bail};
use futures_util::{SinkExt as _, StreamExt as _};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// How long any one step of the VNC conversation may take.
const VNC_STEP: Duration = Duration::from_secs(30);

/// RFB message types, client to server.
const SET_PIXEL_FORMAT: u8 = 0;
const SET_ENCODINGS: u8 = 2;
const FRAMEBUFFER_UPDATE_REQUEST: u8 = 3;
const KEY_EVENT: u8 = 4;
const POINTER_EVENT: u8 = 5;

/// The status a WebSocket upgrade at `url` gets, sending `origin` as a
/// browser would (none: as a native client). 101 when it is accepted.
pub async fn websocket_status(url: &str, origin: Option<&str>) -> anyhow::Result<u16> {
    let mut request = url.into_client_request()?;
    request
        .headers_mut()
        .insert("sec-websocket-protocol", "binary".parse()?);
    if let Some(origin) = origin {
        request.headers_mut().insert("origin", origin.parse()?);
    }
    match tokio_tungstenite::connect_async(request).await {
        Ok((mut ws, response)) => {
            let _ = ws.close(None).await;
            Ok(response.status().as_u16())
        }
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => Ok(response.status().as_u16()),
        Err(e) => Err(e.into()),
    }
}

/// A frame of the screen as a viewer received it: `width × height` pixels,
/// red, green and blue bytes per pixel, row by row.
#[derive(Debug, Clone)]
pub struct Frame {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
    /// `width * height * 3` bytes.
    pub rgb: Vec<u8>,
}

impl Frame {
    /// How many distinct colours it holds (a blank screen has one).
    pub fn colours(&self) -> usize {
        let mut seen = std::collections::HashSet::new();
        for px in self.rgb.chunks_exact(3) {
            seen.insert((px[0], px[1], px[2]));
        }
        seen.len()
    }
}

/// A VNC viewer connected through a WebSocket, as noVNC connects: RFB 3.8,
/// security type None (the web bridge offers no other; the signed URL is
/// the credential), raw encoding, 32-bit true colour.
pub struct Vnc {
    ws: Ws,
    pending: Vec<u8>,
    /// The screen's width, from the server's opening.
    pub width: u16,
    /// Its height.
    pub height: u16,
    /// The desktop's name.
    pub name: String,
}

impl std::fmt::Debug for Vnc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vnc")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

impl Vnc {
    /// Connects to `url` (`ws://…/websockify`) without an `Origin`, as a
    /// native viewer does, and completes the RFB opening.
    pub async fn connect(url: &str) -> anyhow::Result<Self> {
        let mut request = url.into_client_request()?;
        request
            .headers_mut()
            .insert("sec-websocket-protocol", "binary".parse()?);
        let (ws, _) = tokio::time::timeout(VNC_STEP, tokio_tungstenite::connect_async(request))
            .await
            .context("the WebSocket upgrade took too long")?
            .context("connecting the viewer")?;
        let mut vnc = Self {
            ws,
            pending: Vec::new(),
            width: 0,
            height: 0,
            name: String::new(),
        };
        vnc.open().await?;
        Ok(vnc)
    }

    async fn open(&mut self) -> anyhow::Result<()> {
        let version = self.read(12).await?;
        if !version.starts_with(b"RFB 003.") {
            bail!("the server sent no RFB version: {version:?}");
        }
        self.write(b"RFB 003.008\n".to_vec()).await?;
        let count = self.read(1).await?[0];
        if count == 0 {
            let len = self.read_u32().await?;
            let reason = self.read(len as usize).await?;
            bail!("the server refused: {}", String::from_utf8_lossy(&reason));
        }
        let types = self.read(usize::from(count)).await?;
        if !types.contains(&1) {
            bail!("the server offers no security type None: {types:?}");
        }
        self.write(vec![1]).await?;
        let result = self.read_u32().await?;
        if result != 0 {
            bail!("security result {result}");
        }
        // ClientInit: share the desktop with other viewers.
        self.write(vec![1]).await?;
        let init = self.read(20).await?;
        self.width = u16::from_be_bytes([init[0], init[1]]);
        self.height = u16::from_be_bytes([init[2], init[3]]);
        let len = self.read_u32().await?;
        self.name = String::from_utf8_lossy(&self.read(len as usize).await?).into_owned();
        // 32 bits per pixel, depth 24, little-endian, true colour, red in
        // bits 16-23, green 8-15, blue 0-7: each pixel arrives as B, G, R, 0.
        let mut format = vec![SET_PIXEL_FORMAT, 0, 0, 0, 32, 24, 0, 1];
        format.extend_from_slice(&255u16.to_be_bytes());
        format.extend_from_slice(&255u16.to_be_bytes());
        format.extend_from_slice(&255u16.to_be_bytes());
        format.extend_from_slice(&[16, 8, 0, 0, 0, 0]);
        self.write(format).await?;
        // Raw only.
        let mut encodings = vec![SET_ENCODINGS, 0];
        encodings.extend_from_slice(&1u16.to_be_bytes());
        encodings.extend_from_slice(&0i32.to_be_bytes());
        self.write(encodings).await
    }

    /// Asks for the whole screen and returns it once every pixel has come.
    /// The server answers requests in the order it reads messages, so this
    /// also tells that everything sent before it was handled.
    pub async fn frame(&mut self) -> anyhow::Result<Frame> {
        let (w, h) = (usize::from(self.width), usize::from(self.height));
        let mut request = vec![FRAMEBUFFER_UPDATE_REQUEST, 0];
        for v in [0, 0, self.width, self.height] {
            request.extend_from_slice(&v.to_be_bytes());
        }
        self.write(request).await?;
        let mut rgb = vec![0u8; w * h * 3];
        let mut covered = 0usize;
        while covered < w * h {
            match self.read(1).await?[0] {
                // FramebufferUpdate.
                0 => {
                    let head = self.read(3).await?;
                    let rects = u16::from_be_bytes([head[1], head[2]]);
                    for _ in 0..rects {
                        let r = self.read(12).await?;
                        let x = usize::from(u16::from_be_bytes([r[0], r[1]]));
                        let y = usize::from(u16::from_be_bytes([r[2], r[3]]));
                        let rw = usize::from(u16::from_be_bytes([r[4], r[5]]));
                        let rh = usize::from(u16::from_be_bytes([r[6], r[7]]));
                        let encoding = i32::from_be_bytes([r[8], r[9], r[10], r[11]]);
                        if encoding != 0 {
                            bail!("the server sent encoding {encoding}, not raw");
                        }
                        let pixels = self.read(rw * rh * 4).await?;
                        for row in 0..rh {
                            for col in 0..rw {
                                let (px, py) = (x + col, y + row);
                                if px >= w || py >= h {
                                    continue;
                                }
                                let s = (row * rw + col) * 4;
                                let d = (py * w + px) * 3;
                                rgb[d] = pixels[s + 2];
                                rgb[d + 1] = pixels[s + 1];
                                rgb[d + 2] = pixels[s];
                            }
                        }
                        covered += rw * rh;
                    }
                }
                // SetColourMapEntries.
                1 => {
                    let head = self.read(5).await?;
                    let n = usize::from(u16::from_be_bytes([head[3], head[4]]));
                    self.read(n * 6).await?;
                }
                // Bell.
                2 => {}
                // ServerCutText.
                3 => {
                    self.read(3).await?;
                    let len = self.read_u32().await?;
                    self.read(len as usize).await?;
                }
                other => bail!("unknown server message type {other}"),
            }
        }
        Ok(Frame {
            width: w,
            height: h,
            rgb,
        })
    }

    /// Presses and releases each key of `text` (printable ASCII; a keysym
    /// there is the character's code).
    pub async fn type_text(&mut self, text: &str) -> anyhow::Result<()> {
        for c in text.chars() {
            anyhow::ensure!(c.is_ascii() && !c.is_ascii_control(), "cannot type {c:?}");
            self.key(u32::from(c)).await?;
        }
        Ok(())
    }

    /// Presses and releases one key.
    pub async fn key(&mut self, keysym: u32) -> anyhow::Result<()> {
        for down in [1u8, 0] {
            let mut event = vec![KEY_EVENT, down, 0, 0];
            event.extend_from_slice(&keysym.to_be_bytes());
            self.write(event).await?;
        }
        Ok(())
    }

    /// Moves the pointer to `(x, y)` and clicks the left button there.
    pub async fn click(&mut self, x: u16, y: u16) -> anyhow::Result<()> {
        for buttons in [0u8, 1, 0] {
            let mut event = vec![POINTER_EVENT, buttons];
            event.extend_from_slice(&x.to_be_bytes());
            event.extend_from_slice(&y.to_be_bytes());
            self.write(event).await?;
        }
        Ok(())
    }

    /// Waits until the connection ends (the server or something between
    /// cut it); `false` when it is still open after `limit`.
    pub async fn closed_within(&mut self, limit: Duration) -> bool {
        let ended = async {
            loop {
                match self.ws.next().await {
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return,
                    Some(Ok(_)) => {}
                }
            }
        };
        tokio::time::timeout(limit, ended).await.is_ok()
    }

    async fn write(&mut self, bytes: Vec<u8>) -> anyhow::Result<()> {
        tokio::time::timeout(VNC_STEP, self.ws.send(Message::Binary(bytes.into())))
            .await
            .context("sending to the viewer's WebSocket took too long")?
            .context("sending to the viewer's WebSocket")
    }

    async fn read_u32(&mut self) -> anyhow::Result<u32> {
        let b = self.read(4).await?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    async fn read(&mut self, n: usize) -> anyhow::Result<Vec<u8>> {
        while self.pending.len() < n {
            let message = tokio::time::timeout(VNC_STEP, self.ws.next())
                .await
                .context("the VNC server did not answer in time")?;
            match message {
                Some(Ok(Message::Binary(bytes))) => self.pending.extend_from_slice(&bytes),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(other)) => bail!("unexpected WebSocket message {other:?}"),
                Some(Err(e)) => return Err(e).context("reading the viewer's WebSocket"),
                None => bail!("the viewer's WebSocket closed"),
            }
        }
        Ok(self.pending.drain(..n).collect())
    }
}
