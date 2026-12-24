//! Moving blobs to and from storage through signed URLs. A URL is opaque:
//! the daemon PUTs or GETs exactly the URL it was given, with no headers of
//! its own beyond the body's length (and, for an artifact, the media type
//! signed into the URL), and never builds one.

use std::path::Path;
use std::time::Duration;

use futures_util::{StreamExt, TryStreamExt};
use nanode_proto::capsule::Sha256Hex;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufWriter};

use super::blob::{BUFFER, Hashing};

/// A failed transfer is retried this many times.
pub const RETRIES: u32 = 3;

/// How many blobs are sent or fetched at a time: storage takes a while to
/// answer each one, and a few at once share that wait.
const AT_ONCE: usize = 4;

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

/// Runs `transfers`, [`AT_ONCE`] at a time. The first that fails ends the
/// others.
pub async fn a_few_at_once<T>(transfers: impl IntoIterator<Item = T>) -> Result<(), String>
where
    T: Future<Output = Result<(), String>>,
{
    let transfers: Vec<T> = transfers.into_iter().collect();
    futures_util::stream::iter(transfers)
        .buffer_unordered(AT_ONCE)
        .try_collect()
        .await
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
            .map(file_body)
            .map_err(|e| format!("opening {}: {e}", file.display()))
    })
    .await
}

/// A file as a body, read in pieces of [`BUFFER`] (`reqwest`'s own reads
/// 4 KiB at a time, each a trip to a blocking thread).
fn file_body(file: tokio::fs::File) -> reqwest::Body {
    reqwest::Body::wrap_stream(futures_util::stream::try_unfold(file, |mut file| async move {
        let mut piece = Vec::with_capacity(BUFFER);
        let read = file.read_buf(&mut piece).await?;
        Ok::<_, std::io::Error>((read > 0).then_some((piece, file)))
    }))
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
    let file = tokio::fs::File::create(out)
        .await
        .map_err(|e| (format!("creating {}: {e}", out.display()), false))?;
    let mut file = BufWriter::with_capacity(BUFFER, file);
    let mut hashing = Hashing::default();
    while let Some(chunk) = res
        .chunk()
        .await
        .map_err(|e| (format!("the download broke off: {}", without_url(&e)), true))?
    {
        if hashing.bytes() + chunk.len() as u64 > bytes {
            return Err((format!("the blob is longer than its {bytes} bytes"), true));
        }
        hashing.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|e| (format!("writing {}: {e}", out.display()), false))?;
    }
    file.flush()
        .await
        .map_err(|e| (format!("writing {}: {e}", out.display()), false))?;
    let got = hashing.finish();
    if got.bytes != bytes {
        return Err((format!("the blob has {} bytes, not {bytes}", got.bytes), true));
    }
    if got.sha256 != *sha256 {
        return Err((
            format!("the blob's checksum is {}, not {sha256}", got.sha256),
            true,
        ));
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
