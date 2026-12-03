//! The pixel tools (`docs/specs/p5-tools.md`): a screenshot of the whole
//! display, fitted within [`MAX_SHOT`] and returned with its scale, and
//! mouse and keyboard input in that screenshot's coordinates, sent through
//! the desktop's input function.
//!
//! The screenshot is taken by `ffmpeg` (`x11grab`) as the agent user and
//! read from its standard output: the daemon reads no file.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;

use crate::desktop::Screen;
use crate::users::Runner;

/// The largest screenshot returned to the model, in pixels.
pub const MAX_SHOT: (u32, u32) = (1280, 800);

/// The largest PNG read from `ffmpeg`.
const MAX_PNG: u64 = 32 * 1024 * 1024;

/// `PATH` for the agent-user programs the tools run.
pub const AGENT_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// A screenshot of the display.
#[derive(Debug)]
pub struct Shot {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Display pixels per screenshot pixel (1 when it was not shrunk).
    pub scale: f64,
}

/// The size `(width, height)` fitted within `max` keeping its shape, and the
/// scale from the result back to the original. Never enlarged.
pub fn fit(width: u32, height: u32, max: (u32, u32)) -> (u32, u32, f64) {
    let scale = (f64::from(width) / f64::from(max.0))
        .max(f64::from(height) / f64::from(max.1))
        .max(1.0);
    let w = ((f64::from(width) / scale).round() as u32).max(1);
    let h = ((f64::from(height) / scale).round() as u32).max(1);
    (w, h, scale)
}

/// A point in screenshot coordinates as a point on the display, kept on it.
pub fn to_display(screen: &Screen, x: f64, y: f64) -> (i32, i32) {
    let (_, _, scale) = fit(screen.width, screen.height, MAX_SHOT);
    let clamp = |v: f64, size: u32| (v * scale).round().clamp(0.0, f64::from(size.saturating_sub(1))) as i32;
    (clamp(x, screen.width), clamp(y, screen.height))
}

/// The width and height a PNG's header states.
pub fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    if png.len() < 24 || !png.starts_with(SIGNATURE) || &png[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(png[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(png[20..24].try_into().ok()?);
    Some((width, height))
}

/// Takes a screenshot of `screen` as the agent user.
pub async fn screenshot(runner: &Runner, cwd: &Path, screen: &Screen) -> Result<Shot, String> {
    let (width, height, scale) = fit(screen.width, screen.height, MAX_SHOT);
    let mut cmd = runner.command("ffmpeg", cwd);
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-f", "x11grab"])
        .args(["-video_size", &format!("{}x{}", screen.width, screen.height)])
        .args(["-i", &screen.display, "-frames:v", "1"])
        .args(["-vf", &format!("scale={width}:{height}:flags=lanczos")])
        .args(["-f", "image2pipe", "-c:v", "png", "-"])
        .env("PATH", AGENT_PATH)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| format!("starting ffmpeg: {e}"))?;
    let (Some(mut stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err("ffmpeg's pipes are missing".to_owned());
    };
    let run = async {
        let mut png = Vec::new();
        let mut err = Vec::new();
        let mut out = (&mut stdout).take(MAX_PNG);
        let mut diag = (&mut stderr).take(64 * 1024);
        let (read, _) = tokio::join!(out.read_to_end(&mut png), diag.read_to_end(&mut err));
        read.map_err(|e| format!("reading the screenshot: {e}"))?;
        let status = child.wait().await.map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!(
                "ffmpeg could not take a screenshot of {}: {}",
                screen.display,
                String::from_utf8_lossy(&err).trim()
            ));
        }
        Ok(png)
    };
    let png = tokio::time::timeout(Duration::from_secs(15), run)
        .await
        .map_err(|_| "the screenshot took longer than 15 s".to_owned())??;
    let (w, h) = png_size(&png).ok_or("ffmpeg's screenshot is not a PNG")?;
    Ok(Shot {
        png,
        width: w,
        height: h,
        scale,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_display_is_fitted_and_points_scale_back() {
        assert_eq!(fit(1280, 800, MAX_SHOT), (1280, 800, 1.0));
        assert_eq!(fit(800, 600, MAX_SHOT), (800, 600, 1.0));
        let (w, h, s) = fit(1920, 1080, MAX_SHOT);
        assert_eq!((w, h), (1280, 720));
        assert!((s - 1.5).abs() < 1e-9);
        let screen = Screen {
            display: ":1".into(),
            width: 1920,
            height: 1080,
        };
        assert_eq!(to_display(&screen, 100.0, 200.0), (150, 300));
        assert_eq!(to_display(&screen, 5000.0, -3.0), (1919, 0));
    }

    #[test]
    fn png_size_reads_the_header() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(640u32.to_be_bytes());
        png.extend(480u32.to_be_bytes());
        assert_eq!(png_size(&png), Some((640, 480)));
        assert_eq!(png_size(b"GIF89a"), None);
    }
}
