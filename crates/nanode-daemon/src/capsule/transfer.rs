//! Moving blobs to and from storage through signed URLs. A URL is opaque:
//! the daemon PUTs or GETs exactly the URL it was given, with no headers of
//! its own beyond the body's length (and, for an artifact, the media type
//! signed into the URL), and never builds one.

use std::path::Path;
use std::time::Duration;

use nanode_proto::capsule::Sha256Hex;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

/// A failed transfer is retried this many times.
pub const RETRIES: u32 = 3;

/// The longest one transfer may take.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// The HTTP client for blob transfers. Signed URLs are reached directly,
/// as the control plane is.
pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_default()
}

/// The SHA-256 and size of a file.
pub async fn hash_file(path: &Path) -> std::io::Result<(Sha256Hex, u64)> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut file = std::fs::File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 256 * 1024];
        let mut bytes = 0u64;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            bytes += n as u64;
        }
        Ok((digest_hex(hasher), bytes))
    })
    .await
    .map_err(std::io::Error::other)?
}

fn digest_hex(hasher: Sha256) -> Sha256Hex {
    let hex = hex::encode(hasher.finalize());
    Sha256Hex::parse(&hex).unwrap_or_else(|_| unreachable!("a SHA-256 digest is 64 hex digits"))
}

async fn pause(attempt: u32) {
    tokio::time::sleep(Duration::from_millis(250 * 2u64.pow(attempt.min(5)))).await;
}

/// Whether an HTTP status is worth another try.
fn retryable(status: reqwest::StatusCode) -> bool {
    status.is_server_error()
        || status == reqwest::StatusCode::REQUEST_TIMEOUT
        || status == reqwest::StatusCode::TOO_MANY_REQUESTS
}

/// PUTs a file to `url`, streamed, retrying a failure up to [`RETRIES`]
/// times.
pub async fn upload(client: &reqwest::Client, url: &str, file: &Path, bytes: u64) -> Result<(), String> {
    upload_as(client, url, file, bytes, None).await
}

/// [`upload`] with a `Content-Type`, sent exactly as given: an artifact's
/// upload URL has its media type signed in.
pub async fn upload_as(
    client: &reqwest::Client,
    url: &str,
    file: &Path,
    bytes: u64,
    content_type: Option<&str>,
) -> Result<(), String> {
    put(client, url, bytes, content_type, || async {
        tokio::fs::File::open(file)
            .await
            .map(reqwest::Body::from)
            .map_err(|e| format!("opening {}: {e}", file.display()))
    })
    .await
}

/// [`upload_as`] from bytes in memory.
pub async fn upload_bytes_as(
    client: &reqwest::Client,
    url: &str,
    data: &[u8],
    content_type: Option<&str>,
) -> Result<(), String> {
    put(client, url, data.len() as u64, content_type, || async {
        Ok(reqwest::Body::from(data.to_vec()))
    })
    .await
}

/// PUTs the body `body` makes (afresh for each try) to `url`, retrying a
/// failure up to [`RETRIES`] times.
async fn put<F, B>(
    client: &reqwest::Client,
    url: &str,
    bytes: u64,
    content_type: Option<&str>,
    body: F,
) -> Result<(), String>
where
    F: Fn() -> B,
    B: std::future::Future<Output = Result<reqwest::Body, String>>,
{
    let mut last = String::new();
    for attempt in 0..=RETRIES {
        if attempt > 0 {
            pause(attempt).await;
        }
        let body = body().await?;
        let mut put = client.put(url).header(reqwest::header::CONTENT_LENGTH, bytes);
        if let Some(content_type) = content_type {
            put = put.header(reqwest::header::CONTENT_TYPE, content_type);
        }
        let sent = put.body(body).timeout(TRANSFER_TIMEOUT).send().await;
        match sent {
            Ok(res) if res.status().is_success() => return Ok(()),
            Ok(res) => {
                last = format!("the upload was answered {}", res.status());
                if !retryable(res.status()) {
                    break;
                }
            }
            Err(e) => last = format!("the upload failed: {}", without_url(&e)),
        }
    }
    Err(last)
}

/// GETs `url` into `out`, checking its size and SHA-256 as it comes,
/// retrying a failure (a mismatch included) up to [`RETRIES`] times.
pub async fn download(
    client: &reqwest::Client,
    url: &str,
    out: &Path,
    sha256: &Sha256Hex,
    bytes: u64,
) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 0..=RETRIES {
        if attempt > 0 {
            pause(attempt).await;
        }
        match download_once(client, url, out, sha256, bytes).await {
            Ok(()) => return Ok(()),
            Err((e, again)) => {
                last = e;
                if !again {
                    break;
                }
            }
        }
    }
    let _ = tokio::fs::remove_file(out).await;
    Err(last)
}

async fn download_once(
    client: &reqwest::Client,
    url: &str,
    out: &Path,
    sha256: &Sha256Hex,
    bytes: u64,
) -> Result<(), (String, bool)> {
    let mut res = client
        .get(url)
        .timeout(TRANSFER_TIMEOUT)
        .send()
        .await
        .map_err(|e| (format!("the download failed: {}", without_url(&e)), true))?;
    if !res.status().is_success() {
        let status = res.status();
        return Err((format!("the download was answered {status}"), retryable(status)));
    }
    let mut file = tokio::fs::File::create(out)
        .await
        .map_err(|e| (format!("creating {}: {e}", out.display()), false))?;
    let mut hasher = Sha256::new();
    let mut got: u64 = 0;
    while let Some(chunk) = res
        .chunk()
        .await
        .map_err(|e| (format!("the download broke off: {}", without_url(&e)), true))?
    {
        got += chunk.len() as u64;
        if got > bytes {
            return Err((format!("the blob is longer than its {bytes} bytes"), true));
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|e| (format!("writing {}: {e}", out.display()), false))?;
    }
    file.flush()
        .await
        .map_err(|e| (format!("writing {}: {e}", out.display()), false))?;
    if got != bytes {
        return Err((format!("the blob has {got} bytes, not {bytes}"), true));
    }
    let digest = digest_hex(hasher);
    if digest != *sha256 {
        return Err((format!("the blob's checksum is {digest}, not {sha256}"), true));
    }
    Ok(())
}

/// A transfer error's text without the URL, which carries a signature.
fn without_url(e: &reqwest::Error) -> String {
    let e = match e.url() {
        Some(_) => {
            // `without_url` consumes; rebuild the message by hand instead.
            let text = e.to_string();
            match text.find(" for url (") {
                Some(i) => text[..i].to_owned(),
                None => text,
            }
        }
        None => e.to_string(),
    };
    nanode_proto::text::cut_to_chars(&e, 300).to_owned()
}
