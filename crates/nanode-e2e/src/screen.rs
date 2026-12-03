//! What phase 5's tests need besides a system: the screen programs of this
//! computer, the processes of one machine as the process table shows them,
//! a small VNC client that speaks RFB over a WebSocket as noVNC does, and
//! the frames and stream facts of a video read with `ffmpeg` and
//! `ffprobe`.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context as _, bail};
use futures_util::{SinkExt as _, StreamExt as _};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

/// Where the daemon looks for the desktop's programs: root-owned system
/// directories only (`nanoded`'s `desktop::Setup`).
const SYSTEM_DIRS: [&str; 6] = [
    "/usr/local/sbin",
    "/usr/local/bin",
    "/usr/sbin",
    "/usr/bin",
    "/sbin",
    "/bin",
];

/// Where noVNC's pages may be, as the daemon looks for them.
const NOVNC_DIRS: [&str; 3] = ["/usr/share/novnc", "/usr/share/webapps/novnc", "/opt/novnc"];

/// Where a browser installed for browser automation keeps its builds.
const BROWSER_STORE: &str = "/opt/pw-browsers";

/// The names a browser has on `PATH`, as the daemon looks for them.
const BROWSER_NAMES: [&str; 3] = ["chromium", "chromium-browser", "google-chrome"];

fn executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn in_system_dirs(name: &str) -> Option<PathBuf> {
    SYSTEM_DIRS
        .iter()
        .map(|d| Path::new(d).join(name))
        .find(|p| executable(p))
}

/// The browser the daemon is given: `NANODE_CHROMIUM_BIN` when it names
/// one, else a Chromium in the browser store (`/opt/pw-browsers/chromium`,
/// or `<build>/chrome-linux64/chrome` there), else one on `PATH`.
pub fn chromium() -> Option<PathBuf> {
    if let Some(named) = std::env::var_os("NANODE_CHROMIUM_BIN").filter(|v| !v.is_empty()) {
        let named = PathBuf::from(named);
        return executable(&named).then_some(named);
    }
    let store = Path::new(BROWSER_STORE);
    let direct = store.join("chromium");
    if executable(&direct) {
        return Some(direct);
    }
    let mut builds: Vec<PathBuf> = std::fs::read_dir(store)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|e| e.path().join("chrome-linux64/chrome"))
                .filter(|p| executable(p))
                .collect()
        })
        .unwrap_or_default();
    builds.sort();
    if let Some(newest) = builds.pop() {
        return Some(newest);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .flat_map(|dir| BROWSER_NAMES.iter().map(move |n| dir.join(n)))
        .find(|p| executable(p))
}

/// What the screen tests need and this computer lacks: the desktop's
/// programs, noVNC's pages, `ffmpeg`, `ffprobe` and a browser. Empty when
/// everything is there.
pub fn missing_screen_programs() -> Vec<String> {
    let mut missing: Vec<String> = [
        "Xvfb", "openbox", "x11vnc", "xdotool", "xprop", "ffmpeg", "ffprobe",
    ]
    .into_iter()
    .filter(|name| in_system_dirs(name).is_none())
    .map(str::to_owned)
    .collect();
    if !NOVNC_DIRS.iter().any(|d| Path::new(d).join("vnc.html").is_file()) {
        missing.push("noVNC's pages".to_owned());
    }
    if chromium().is_none() {
        missing.push("a Chromium (set NANODE_CHROMIUM_BIN)".to_owned());
    }
    missing
}

/// Skips the test, saying why, when a screen program is missing.
#[macro_export]
macro_rules! screen_or_skip {
    ($name:expr) => {
        let missing = $crate::screen::missing_screen_programs();
        if !missing.is_empty() {
            eprintln!("SKIPPED {}: this computer lacks {}", $name, missing.join(", "));
            return;
        }
    };
}

// ---- The process table ----------------------------------------------------

/// One process, as `/proc` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proc {
    /// Its id.
    pub pid: i32,
    /// Its process group.
    pub pgid: i32,
    /// Its real user id.
    pub uid: u32,
    /// The base name of the program it runs (`argv[0]`, else `comm`).
    pub name: String,
    /// Its arguments, joined by spaces.
    pub cmdline: String,
}

impl Proc {
    /// What part of a screen this process is, if it is one: the display
    /// server, the window manager, the VNC server, the web bridge, the
    /// browser, the recorder, or a program that only talks to a display.
    pub fn screen_part(&self) -> Option<&'static str> {
        let name = self.name.as_str();
        Some(match name {
            "Xvfb" | "Xorg" | "X" => "display",
            "openbox" => "window manager",
            "x11vnc" => "VNC server",
            "ffmpeg" => "recorder",
            "xdotool" | "xprop" | "xdpyinfo" | "xwd" | "import" | "scrot" => "display client",
            _ if name.starts_with("nanoded") && self.cmdline.contains("desktop-bridge") => "web bridge",
            _ if name.contains("chrome") || name.contains("chromium") => "browser",
            _ if self.cmdline.contains("--user-data-dir=") || self.cmdline.contains("--type=renderer") => {
                "browser"
            }
            _ => return None,
        })
    }
}

impl std::fmt::Display for Proc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut cmd: String = self.cmdline.chars().take(160).collect();
        if cmd.len() < self.cmdline.len() {
            cmd.push('…');
        }
        write!(
            f,
            "pid {} pgid {} uid {} {}: {cmd}",
            self.pid, self.pgid, self.uid, self.name
        )
    }
}

/// The process group the local provider recorded for a machine
/// (`meta.json`), while it has one.
pub fn machine_group(machine_dir: &Path) -> Option<i32> {
    let meta = std::fs::read_to_string(machine_dir.join("meta.json")).ok()?;
    let meta: serde_json::Value = serde_json::from_str(&meta).ok()?;
    meta["pgid"].as_i64().and_then(|g| i32::try_from(g).ok())
}

/// Every process of the computer that belongs to `dir`: in process group
/// `group`, or working in, homed in (`HOME`, `NANODE_HOME`) or naming a
/// path under `dir`. A machine's own processes all do: the local provider
/// gives each machine a directory that holds its home, its daemon's state
/// and its workspace, and a program that leaves the machine's process
/// group (the desktop leads a group of its own) still lives there. Reading
/// another user's environment needs root, which these tests run as; for
/// processes it cannot read, only the group and the arguments count.
pub fn processes_of(dir: &Path, group: Option<i32>) -> Vec<Proc> {
    let mut roots = vec![dir.to_string_lossy().into_owned()];
    if let Ok(real) = dir.canonicalize() {
        let real = real.to_string_lossy().into_owned();
        if !roots.contains(&real) {
            roots.push(real);
        }
    }
    let under = |path: &str| {
        roots
            .iter()
            .any(|r| path == r || path.starts_with(&format!("{r}/")))
    };
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let me = std::process::id();
    let mut found = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        if u32::try_from(pid).ok() == Some(me) {
            continue;
        }
        let Some(proc) = read_proc(pid) else { continue };
        let cwd = std::fs::read_link(format!("/proc/{pid}/cwd"))
            .map(|p| p.to_string_lossy().trim_end_matches(" (deleted)").to_owned())
            .unwrap_or_default();
        let env = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
        let homed = env.split(|b| *b == 0).any(|var| {
            let var = String::from_utf8_lossy(var);
            ["HOME=", "NANODE_HOME=", "PWD="]
                .iter()
                .any(|k| var.strip_prefix(k).is_some_and(&under))
        });
        let belongs = group.is_some_and(|g| g == proc.pgid)
            || under(&cwd)
            || homed
            || roots.iter().any(|r| proc.cmdline.contains(r.as_str()));
        if belongs {
            found.push(proc);
        }
    }
    found.sort_by_key(|p| p.pid);
    found
}

/// The directories outside its profile that each running browser of
/// `procs` holds: Chromium keeps its single-instance socket in a directory
/// of its own under the temporary directory (`SingletonSocket` in the
/// profile links there), and only a clean exit removes it. When that
/// temporary directory is a link (the daemon gives a short one in `/tmp`
/// when the home is too deep for a socket's path), the link is listed too.
pub fn browser_temp_dirs(procs: &[Proc]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for proc in procs {
        let Some(profile) = proc
            .cmdline
            .split(' ')
            .find_map(|a| a.strip_prefix("--user-data-dir="))
        else {
            continue;
        };
        if let Ok(socket) = std::fs::read_link(Path::new(profile).join("SingletonSocket"))
            && let Some(dir) = socket.parent()
            && !found.iter().any(|d: &PathBuf| d == dir)
        {
            found.push(dir.to_path_buf());
            if let Some(tmp) = dir.parent()
                && std::fs::symlink_metadata(tmp).is_ok_and(|m| m.file_type().is_symlink())
            {
                found.push(tmp.to_path_buf());
            }
        }
    }
    found
}

/// The processes of `dir` (see [`processes_of`]) that are part of a screen.
pub fn screen_processes(dir: &Path, group: Option<i32>) -> Vec<Proc> {
    processes_of(dir, group)
        .into_iter()
        .filter(|p| p.screen_part().is_some())
        .collect()
}

fn read_proc(pid: i32) -> Option<Proc> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // `comm` is in parentheses and may hold anything; the fields after
    // the last `)` are fixed: state, ppid, pgrp, …
    let close = stat.rfind(')')?;
    let comm = stat.get(stat.find('(')? + 1..close)?.to_owned();
    let mut fields = stat.get(close + 2..)?.split_whitespace();
    let pgid = fields.nth(2)?.parse().ok()?;
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let uid = status
        .lines()
        .find_map(|l| l.strip_prefix("Uid:"))
        .and_then(|l| l.split_whitespace().next())
        .and_then(|u| u.parse().ok())?;
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let args: Vec<String> = raw
        .split(|b| *b == 0)
        .filter(|a| !a.is_empty())
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect();
    let name = args
        .first()
        .and_then(|a| Path::new(a).file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or(comm);
    Some(Proc {
        pid,
        pgid,
        uid,
        name,
        cmdline: args.join(" "),
    })
}

// ---- A VNC client over WebSocket -----------------------------------------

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

// ---- Videos --------------------------------------------------------------

/// What `ffprobe` says of a video file's first video stream and container.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoFacts {
    /// `codec_name`, such as `h264`.
    pub codec: String,
    /// `pix_fmt`, such as `yuv420p`.
    pub pixel_format: String,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// The container's `format_name`, such as `mov,mp4,m4a,3gp,3g2,mj2`.
    pub container: String,
    /// The container's duration in seconds.
    pub seconds: f64,
}

/// Runs `ffprobe` on `path`.
pub async fn probe(path: &Path) -> anyhow::Result<VideoFacts> {
    let out = tokio::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name,pix_fmt,width,height:format=format_name,duration",
            "-of",
            "json",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .await
        .context("running ffprobe")?;
    if !out.status.success() {
        bail!("ffprobe: {}", String::from_utf8_lossy(&out.stderr));
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).context("ffprobe's JSON")?;
    let stream = &v["streams"][0];
    let text = |x: &serde_json::Value| x.as_str().unwrap_or("").to_owned();
    Ok(VideoFacts {
        codec: text(&stream["codec_name"]),
        pixel_format: text(&stream["pix_fmt"]),
        width: stream["width"].as_u64().unwrap_or(0) as u32,
        height: stream["height"].as_u64().unwrap_or(0) as u32,
        container: text(&v["format"]["format_name"]),
        seconds: v["format"]["duration"]
            .as_str()
            .and_then(|d| d.parse().ok())
            .unwrap_or(0.0),
    })
}

/// The video's frames, `per_second` of them for each second, each scaled
/// to `width × height` and given as RGB bytes, in order.
pub async fn frames(path: &Path, per_second: u32, width: u32, height: u32) -> anyhow::Result<Vec<Frame>> {
    let out = tokio::process::Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args([
            "-vf",
            &format!("fps={per_second},scale={width}:{height}"),
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-",
        ])
        .stdin(Stdio::null())
        .output()
        .await
        .context("running ffmpeg")?;
    if !out.status.success() {
        bail!("ffmpeg: {}", String::from_utf8_lossy(&out.stderr));
    }
    let size = (width * height * 3) as usize;
    Ok(out
        .stdout
        .chunks_exact(size)
        .map(|c| Frame {
            width: width as usize,
            height: height as usize,
            rgb: c.to_vec(),
        })
        .collect())
}

/// The mean colour of a rectangle of `frame`, as red, green, blue.
pub fn mean_colour(frame: &Frame, x: std::ops::Range<usize>, y: std::ops::Range<usize>) -> (u8, u8, u8) {
    let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
    for row in y {
        for col in x.clone() {
            let i = (row * frame.width + col) * 3;
            r += u64::from(frame.rgb[i]);
            g += u64::from(frame.rgb[i + 1]);
            b += u64::from(frame.rgb[i + 2]);
            n += 1;
        }
    }
    let n = n.max(1);
    ((r / n) as u8, (g / n) as u8, (b / n) as u8)
}

/// Whether an MP4's index (`moov`) comes before its media (`mdat`), so it
/// plays before it has fully arrived (`+faststart`).
pub fn index_first(mp4: &[u8]) -> bool {
    let boxes = top_level_boxes(mp4);
    let at = |tag: &[u8; 4]| boxes.iter().position(|b| b == tag);
    matches!((at(b"moov"), at(b"mdat")), (Some(m), Some(d)) if m < d)
}

/// The types of an MP4's top-level boxes, in file order.
pub fn top_level_boxes(mp4: &[u8]) -> Vec<[u8; 4]> {
    let mut types = Vec::new();
    let mut at = 0usize;
    while at + 8 <= mp4.len() {
        let size = u32::from_be_bytes([mp4[at], mp4[at + 1], mp4[at + 2], mp4[at + 3]]) as usize;
        let kind = [mp4[at + 4], mp4[at + 5], mp4[at + 6], mp4[at + 7]];
        types.push(kind);
        let size = match size {
            0 => mp4.len() - at,
            1 if at + 16 <= mp4.len() => {
                let mut large = [0u8; 8];
                large.copy_from_slice(&mp4[at + 8..at + 16]);
                usize::try_from(u64::from_be_bytes(large)).unwrap_or(usize::MAX)
            }
            n => n,
        };
        if size < 8 {
            break;
        }
        at = at.saturating_add(size);
    }
    types
}
