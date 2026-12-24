//! The frames and stream facts of a video, read with `ffmpeg` and `ffprobe`.

use std::path::Path;
use std::process::Stdio;

use anyhow::{Context as _, bail};

use super::Frame;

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
