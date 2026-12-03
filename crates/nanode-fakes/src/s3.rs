//! A fake of Supabase Storage's S3 endpoint: one bucket, path-style, behind
//! a path prefix (`/storage/v1/s3` unless configured otherwise).
//!
//! Surface, under `{prefix}/{bucket}`:
//!
//! | Request | Does |
//! |---|---|
//! | `PUT /{key}` | PutObject. 413 `EntityTooLarge` above the size limit. |
//! | `GET /{key}` | GetObject, with one `Range` (`bytes=a-b`, `a-`, `-n`) answered 206; several ranges get the whole object, as Supabase does |
//! | `HEAD /{key}` | HeadObject; 404 with no body when absent |
//! | `DELETE /{key}` | DeleteObject; 204 whether or not it existed |
//! | `GET ?list-type=2` | ListObjectsV2 with `prefix`, `continuation-token`, `start-after`, `max-keys` |
//!
//! Every request must carry a valid Signature Version 4, in the
//! `Authorization` header or in the query (a presigned URL); see
//! [`sigv4`] for what is checked. A bad, expired or tampered signature is
//! 403 with S3's error XML. Checksum headers (`x-amz-checksum-*`,
//! `Content-MD5`) are ignored, as Supabase ignores them.
//!
//! Strict where S3 is: a header-signed PUT's body must hash to its
//! `x-amz-content-sha256` (400 `XAmzContentSHA256Mismatch`), and every
//! `x-amz-*` header sent must be signed, and a URL that signs
//! `content-length` takes a body of that length only, and one that signs
//! `content-type` a body sent with that type only (any other, or none, is
//! a signature that does not match). An object keeps the `Content-Type` it
//! was put with (`application/octet-stream` when none was sent) and is
//! answered with it; a GET's `response-content-type` and
//! `response-content-disposition` override the answer's headers, as on S3
//! (where they are honoured only on signed requests, which every request
//! here is). Lax where Supabase
//! is: a PUT without `Content-Length` (a chunked body) is accepted when the
//! length is not signed, and the region
//! must match exactly (Supabase can be configured to accept `us-east-1` and
//! `auto` too). Multipart uploads are not served (501): Nanode does not use
//! them.
//!
//! Test handle: read, write, corrupt and delete objects directly, list keys,
//! move the fake's clock, and see every request with whether it was
//! presigned.

pub mod sigv4;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use sha2::{Digest as _, Sha256};
use url::Url;

use crate::keys::random_hex;
use crate::serve::{Served, serve_listener};

/// How the fake behaves.
#[derive(Debug, Clone)]
pub struct FakeS3Config {
    /// Where to listen; port 0 picks a free port.
    pub addr: SocketAddr,
    /// The path the S3 API is served under, without a trailing slash; empty
    /// for none (as MinIO serves it).
    pub prefix: String,
    /// The one bucket.
    pub bucket: String,
    /// The signing region.
    pub region: String,
    /// The access key id; generated when `None`.
    pub access_key_id: Option<String>,
    /// The secret key; generated when `None`.
    pub secret_access_key: Option<String>,
    /// The largest object a PUT may store. Supabase's free plan allows
    /// 50 MB (52428800 bytes) per object.
    pub max_object_bytes: u64,
    /// The most keys one listing page holds (S3 and Supabase: 1000).
    pub page_size: usize,
}

impl Default for FakeS3Config {
    fn default() -> Self {
        Self {
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            prefix: "/storage/v1/s3".to_owned(),
            bucket: "nanode-capsules".to_owned(),
            region: "local".to_owned(),
            access_key_id: None,
            secret_access_key: None,
            max_object_bytes: 52_428_800,
            page_size: 1000,
        }
    }
}

/// Why the fake could not start.
#[derive(Debug, thiserror::Error)]
pub enum FakeError {
    /// Binding the port.
    #[error("fake S3 could not start: {0}")]
    Io(#[from] std::io::Error),
    /// A URL that does not parse.
    #[error("fake S3 built a bad URL: {0}")]
    Url(#[from] url::ParseError),
}

/// One request as the fake received it.
#[derive(Debug, Clone)]
pub struct S3Request {
    /// Order of arrival, from 1.
    pub seq: u64,
    /// The method.
    pub method: String,
    /// The object key, decoded; `None` for a bucket request (a listing).
    pub key: Option<String>,
    /// Signed in the query (a presigned URL) rather than in the header.
    pub presigned: bool,
    /// Whether a PUT carried `Content-Length`.
    pub content_length: Option<u64>,
    /// The status answered.
    pub status: u16,
    /// The S3 error code, when refused.
    pub error: Option<String>,
}

struct World {
    objects: BTreeMap<String, Bytes>,
    /// The `Content-Type` each object was put with.
    types: BTreeMap<String, String>,
    requests: Vec<S3Request>,
    clock_offset: chrono::Duration,
}

struct Shared {
    cfg: FakeS3Config,
    access_key_id: String,
    secret_access_key: String,
    world: Mutex<World>,
}

impl Shared {
    fn world(&self) -> MutexGuard<'_, World> {
        self.world
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        chrono::Utc::now() + self.world().clock_offset
    }
}

/// The running fake.
pub struct FakeS3 {
    shared: Arc<Shared>,
    endpoint: Url,
    served: Option<Served>,
}

impl std::fmt::Debug for FakeS3 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeS3")
            .field("endpoint", &self.endpoint.as_str())
            .finish_non_exhaustive()
    }
}

impl FakeS3 {
    /// Start serving.
    pub async fn start(cfg: FakeS3Config) -> Result<Self, FakeError> {
        let listener = tokio::net::TcpListener::bind(cfg.addr).await?;
        let endpoint = Url::parse(&format!(
            "http://{}{}",
            listener.local_addr()?,
            cfg.prefix.trim_end_matches('/')
        ))?;
        let shared = Arc::new(Shared {
            access_key_id: cfg
                .access_key_id
                .clone()
                .unwrap_or_else(|| format!("nanode-dummy-ak-{}", random_hex(12))),
            secret_access_key: cfg
                .secret_access_key
                .clone()
                .unwrap_or_else(|| format!("nanode-dummy-sk-{}", random_hex(24))),
            cfg,
            world: Mutex::new(World {
                objects: BTreeMap::new(),
                types: BTreeMap::new(),
                requests: Vec::new(),
                clock_offset: chrono::Duration::zero(),
            }),
        });
        let router = Router::new().fallback(handle).with_state(shared.clone());
        let served = serve_listener(router, listener)?;
        tracing::info!(endpoint = %endpoint, "fake s3 listening");
        Ok(Self {
            shared,
            endpoint,
            served: Some(served),
        })
    }

    /// `http://127.0.0.1:<port>{prefix}`, without a trailing slash: what
    /// `S3_ENDPOINT` should be.
    pub fn endpoint(&self) -> &Url {
        &self.endpoint
    }

    /// The bucket (`S3_BUCKET`).
    pub fn bucket(&self) -> &str {
        &self.shared.cfg.bucket
    }

    /// The region (`S3_REGION`).
    pub fn region(&self) -> &str {
        &self.shared.cfg.region
    }

    /// The access key id (`S3_ACCESS_KEY_ID`).
    pub fn access_key_id(&self) -> &str {
        &self.shared.access_key_id
    }

    /// The secret key (`S3_SECRET_ACCESS_KEY`).
    pub fn secret_access_key(&self) -> &str {
        &self.shared.secret_access_key
    }

    /// An object's bytes.
    pub fn object(&self, key: &str) -> Option<Bytes> {
        self.shared.world().objects.get(key).cloned()
    }

    /// Store an object directly.
    pub fn put_object(&self, key: &str, body: impl Into<Bytes>) {
        let mut world = self.shared.world();
        world.objects.insert(key.to_owned(), body.into());
        world.types.remove(key);
    }

    /// The `Content-Type` an object was put with, if one was sent.
    pub fn object_type(&self, key: &str) -> Option<String> {
        self.shared.world().types.get(key).cloned()
    }

    /// Delete an object directly. True when it was there.
    pub fn delete_object(&self, key: &str) -> bool {
        let mut world = self.shared.world();
        world.types.remove(key);
        world.objects.remove(key).is_some()
    }

    /// Flip the first byte of an object, keeping its size. True when it was
    /// there and not empty.
    pub fn corrupt_object(&self, key: &str) -> bool {
        let mut world = self.shared.world();
        let Some(body) = world.objects.get(key) else {
            return false;
        };
        if body.is_empty() {
            return false;
        }
        let mut bytes = body.to_vec();
        bytes[0] ^= 0xff;
        world.objects.insert(key.to_owned(), Bytes::from(bytes));
        true
    }

    /// Every key, in order.
    pub fn keys(&self) -> Vec<String> {
        self.shared.world().objects.keys().cloned().collect()
    }

    /// Every request so far.
    pub fn requests(&self) -> Vec<S3Request> {
        self.shared.world().requests.clone()
    }

    /// Forget the requests so far.
    pub fn clear_requests(&self) {
        self.shared.world().requests.clear();
    }

    /// Move the fake's clock forward (or back) by `by` from now on, to
    /// expire presigned URLs without waiting.
    pub fn advance_clock(&self, by: Duration) {
        let by = chrono::Duration::from_std(by).unwrap_or(chrono::Duration::zero());
        self.shared.world().clock_offset += by;
    }

    /// Stop serving and wait for requests in flight.
    pub async fn shutdown(mut self) {
        if let Some(served) = self.served.take() {
            served.shutdown().await;
        }
    }
}

/// An S3 error answer.
fn s3_error(status: StatusCode, code: &str, message: &str) -> Response {
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Error><Code>{}</Code><Message>{}</Message></Error>",
        xml_escape(code),
        xml_escape(message)
    );
    (
        status,
        [(header::CONTENT_TYPE, HeaderValue::from_static("application/xml"))],
        body,
    )
        .into_response()
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// A refused request, before or after its signature was checked.
struct Answer {
    response: Response,
    error: Option<String>,
}

impl Answer {
    fn ok(response: Response) -> Self {
        Self {
            response,
            error: None,
        }
    }

    fn err(status: StatusCode, code: &str, message: &str) -> Self {
        Self {
            response: s3_error(status, code, message),
            error: Some(code.to_owned()),
        }
    }
}

async fn handle(State(shared): State<Arc<Shared>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let method = parts.method.clone();
    let raw_path = parts.uri.path().to_owned();
    let raw_query = parts.uri.query().unwrap_or("").to_owned();
    let content_length = parts
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());

    let mut record = S3Request {
        seq: 0,
        method: method.to_string(),
        key: None,
        presigned: false,
        content_length,
        status: 0,
        error: None,
    };
    let answer = serve(
        &shared,
        &method,
        &raw_path,
        &raw_query,
        &parts.headers,
        body,
        &mut record,
    )
    .await;
    let mut response = answer.response;
    if method == Method::HEAD {
        // A HEAD answer has no body; keep only the status and headers.
        *response.body_mut() = Body::empty();
    }
    record.status = response.status().as_u16();
    record.error = answer.error;
    let mut world = shared.world();
    record.seq = world.requests.len() as u64 + 1;
    world.requests.push(record);
    response
}

async fn serve(
    shared: &Shared,
    method: &Method,
    raw_path: &str,
    raw_query: &str,
    headers: &HeaderMap,
    body: Body,
    record: &mut S3Request,
) -> Answer {
    let cfg = &shared.cfg;
    let prefix = cfg.prefix.trim_end_matches('/');
    let Some(rest) = raw_path.strip_prefix(prefix) else {
        return Answer::err(StatusCode::NOT_FOUND, "NoSuchKey", "not under the S3 prefix");
    };
    // `rest` is `/{bucket}` or `/{bucket}/{key}`.
    let Some(rest) = rest.strip_prefix('/') else {
        return Answer::err(StatusCode::NOT_FOUND, "NoSuchBucket", "no bucket in the path");
    };
    let (raw_bucket, raw_key) = match rest.split_once('/') {
        Some((b, k)) => (b, Some(k)),
        None => (rest, None),
    };
    let Some(bucket) = sigv4::decode(raw_bucket) else {
        return Answer::err(StatusCode::BAD_REQUEST, "InvalidURI", "the path is not UTF-8");
    };
    if bucket != cfg.bucket {
        return Answer::err(
            StatusCode::NOT_FOUND,
            "NoSuchBucket",
            "The specified bucket does not exist",
        );
    }
    let key = match raw_key {
        Some(raw) => match sigv4::decode(raw) {
            Some(k) if !k.is_empty() => Some(k),
            Some(_) => None,
            None => return Answer::err(StatusCode::BAD_REQUEST, "InvalidURI", "the key is not UTF-8"),
        },
        None => None,
    };
    record.key = key.clone();

    let mut query = Vec::new();
    for pair in raw_query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        match (sigv4::decode(k), sigv4::decode(v)) {
            (Some(k), Some(v)) => query.push((k, v)),
            _ => return Answer::err(StatusCode::BAD_REQUEST, "InvalidURI", "the query is not UTF-8"),
        }
    }
    let mut header_values: BTreeMap<String, String> = BTreeMap::new();
    for name in headers.keys() {
        let values: Vec<&str> = headers
            .get_all(name)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        header_values.insert(name.as_str().to_owned(), values.join(","));
    }

    record.presigned = query.iter().any(|(k, _)| k == "X-Amz-Signature");
    let checked = match sigv4::check(
        &sigv4::Server {
            access_key_id: &shared.access_key_id,
            secret_access_key: &shared.secret_access_key,
            region: &cfg.region,
        },
        &sigv4::Received {
            method: method.as_str(),
            raw_path,
            query: &query,
            headers: &header_values,
        },
        shared.now(),
    ) {
        Ok(c) => c,
        Err(refusal) => {
            let status = StatusCode::from_u16(refusal.status).unwrap_or(StatusCode::FORBIDDEN);
            return Answer::err(status, refusal.code, &refusal.message);
        }
    };
    if checked.payload_hash.starts_with("STREAMING-") {
        return Answer::err(
            StatusCode::NOT_IMPLEMENTED,
            "NotImplemented",
            "chunked signing is not served by this fake",
        );
    }

    let is_multipart = query.iter().any(|(k, _)| k == "uploads" || k == "uploadId");
    match (method, key) {
        (_, Some(_)) if is_multipart => Answer::err(
            StatusCode::NOT_IMPLEMENTED,
            "NotImplemented",
            "multipart uploads are not served by this fake",
        ),
        (&Method::PUT, Some(key)) => put(shared, &key, headers, body, &checked).await,
        (&Method::GET, Some(key)) => get(shared, &key, headers, &query),
        (&Method::HEAD, Some(key)) => match shared.object_len(&key) {
            Some(len) => Answer::ok(object_response(
                StatusCode::OK,
                len as u64,
                None,
                Body::empty(),
                &shared.content_headers(&key, &[]),
            )),
            None => Answer::err(
                StatusCode::NOT_FOUND,
                "NoSuchKey",
                "The specified key does not exist.",
            ),
        },
        (&Method::DELETE, Some(key)) => {
            let mut world = shared.world();
            world.objects.remove(&key);
            world.types.remove(&key);
            Answer::ok(StatusCode::NO_CONTENT.into_response())
        }
        (&Method::GET, None) => list(shared, &query),
        _ => Answer::err(
            StatusCode::METHOD_NOT_ALLOWED,
            "MethodNotAllowed",
            "The specified method is not allowed against this resource.",
        ),
    }
}

async fn put(
    shared: &Shared,
    key: &str,
    headers: &HeaderMap,
    body: Body,
    checked: &sigv4::Checked,
) -> Answer {
    let limit = shared.cfg.max_object_bytes;
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > limit) {
        return too_large();
    }
    let max = usize::try_from(limit.saturating_add(1)).unwrap_or(usize::MAX);
    let bytes = match axum::body::to_bytes(body, max).await {
        Ok(b) => b,
        Err(_) => return too_large(),
    };
    if bytes.len() as u64 > limit {
        return too_large();
    }
    // A signed length binds the body: a body of another size is refused.
    if checked.signed_headers.iter().any(|h| h == "content-length") && declared != Some(bytes.len() as u64) {
        return Answer::err(
            StatusCode::BAD_REQUEST,
            "IncompleteBody",
            "You did not provide the number of bytes specified by the Content-Length HTTP header.",
        );
    }
    if checked.payload_hash != "UNSIGNED-PAYLOAD"
        && hex::encode(Sha256::digest(&bytes)) != checked.payload_hash
    {
        return Answer::err(
            StatusCode::BAD_REQUEST,
            "XAmzContentSHA256Mismatch",
            "The provided 'x-amz-content-sha256' header does not match what was computed.",
        );
    }
    let etag = format!("\"{}\"", &hex::encode(Sha256::digest(&bytes))[..32]);
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let mut world = shared.world();
    world.objects.insert(key.to_owned(), bytes);
    match content_type {
        Some(t) => world.types.insert(key.to_owned(), t),
        None => world.types.remove(key),
    };
    drop(world);
    let mut response = StatusCode::OK.into_response();
    if let Ok(v) = HeaderValue::from_str(&etag) {
        response.headers_mut().insert(header::ETAG, v);
    }
    Answer::ok(response)
}

fn too_large() -> Answer {
    Answer::err(
        StatusCode::PAYLOAD_TOO_LARGE,
        "EntityTooLarge",
        "Your proposed upload exceeds the maximum allowed size",
    )
}

/// The `Content-Type` and `Content-Disposition` an object is answered
/// with.
struct ContentHeaders {
    content_type: String,
    disposition: Option<String>,
}

impl Shared {
    /// The object's size, with the world's lock taken and released here.
    fn object_len(&self, key: &str) -> Option<usize> {
        self.world().objects.get(key).map(Bytes::len)
    }

    /// The object's stored type, or what the GET's `response-*` parameters
    /// ask for instead.
    fn content_headers(&self, key: &str, query: &[(String, String)]) -> ContentHeaders {
        let q = |name: &str| query.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
        let stored = self.world().types.get(key).cloned();
        ContentHeaders {
            content_type: q("response-content-type")
                .or(stored)
                .unwrap_or_else(|| "application/octet-stream".to_owned()),
            disposition: q("response-content-disposition"),
        }
    }
}

fn object_response(
    status: StatusCode,
    length: u64,
    range: Option<String>,
    body: Body,
    content: &ContentHeaders,
) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let h = response.headers_mut();
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&content.content_type)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    if let Some(v) = content
        .disposition
        .as_deref()
        .and_then(|d| HeaderValue::from_str(d).ok())
    {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Some(range) = range.and_then(|r| HeaderValue::from_str(&r).ok()) {
        h.insert(header::CONTENT_RANGE, range);
    }
    response
}

fn get(shared: &Shared, key: &str, headers: &HeaderMap, query: &[(String, String)]) -> Answer {
    let Some(body) = shared.world().objects.get(key).cloned() else {
        return Answer::err(
            StatusCode::NOT_FOUND,
            "NoSuchKey",
            "The specified key does not exist.",
        );
    };
    let len = body.len() as u64;
    let content = shared.content_headers(key, query);
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    // Several ranges get the whole object, as Supabase answers them.
    let Some(spec) = range
        .and_then(|r| r.strip_prefix("bytes="))
        .filter(|s| !s.contains(','))
    else {
        return Answer::ok(object_response(
            StatusCode::OK,
            len,
            None,
            Body::from(body),
            &content,
        ));
    };
    let bounds = match spec.split_once('-') {
        Some(("", n)) => n
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0)
            .map(|n| (len.saturating_sub(n), len.saturating_sub(1))),
        Some((a, "")) => a.parse::<u64>().ok().map(|a| (a, len.saturating_sub(1))),
        Some((a, b)) => match (a.parse::<u64>(), b.parse::<u64>()) {
            (Ok(a), Ok(b)) if a <= b => Some((a, b.min(len.saturating_sub(1)))),
            _ => None,
        },
        None => None,
    };
    match bounds {
        Some((start, end)) if start < len && start <= end => {
            let slice =
                body.slice(usize::try_from(start).unwrap_or(0)..usize::try_from(end + 1).unwrap_or(0));
            Answer::ok(object_response(
                StatusCode::PARTIAL_CONTENT,
                end - start + 1,
                Some(format!("bytes {start}-{end}/{len}")),
                Body::from(slice),
                &content,
            ))
        }
        _ => Answer::err(
            StatusCode::RANGE_NOT_SATISFIABLE,
            "InvalidRange",
            "The requested range is not satisfiable",
        ),
    }
}

fn list(shared: &Shared, query: &[(String, String)]) -> Answer {
    let q = |name: &str| query.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
    if q("list-type") != Some("2") {
        return Answer::err(
            StatusCode::NOT_IMPLEMENTED,
            "NotImplemented",
            "only ListObjectsV2 is served by this fake",
        );
    }
    let prefix = q("prefix").unwrap_or("");
    let page_size = q("max-keys")
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(shared.cfg.page_size)
        .min(shared.cfg.page_size);
    // The token is the last key of the previous page, hex-encoded so that
    // callers treat it as opaque.
    let after = match q("continuation-token") {
        Some(token) => match token
            .strip_prefix("ct-")
            .and_then(|h| hex::decode(h).ok())
            .and_then(|b| String::from_utf8(b).ok())
        {
            Some(key) => key,
            None => {
                return Answer::err(
                    StatusCode::BAD_REQUEST,
                    "InvalidArgument",
                    "The continuation token provided is incorrect",
                );
            }
        },
        None => q("start-after").unwrap_or("").to_owned(),
    };
    let world = shared.world();
    let mut matching = world
        .objects
        .iter()
        .filter(|(k, _)| k.starts_with(prefix) && k.as_str() > after.as_str());
    let page: Vec<(&String, &Bytes)> = matching.by_ref().take(page_size).collect();
    let truncated = matching.next().is_some();
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">",
    );
    xml.push_str(&format!(
        "<Name>{}</Name><Prefix>{}</Prefix><KeyCount>{}</KeyCount><MaxKeys>{page_size}</MaxKeys><IsTruncated>{truncated}</IsTruncated>",
        xml_escape(&shared.cfg.bucket),
        xml_escape(prefix),
        page.len()
    ));
    for (key, body) in &page {
        xml.push_str(&format!(
            "<Contents><Key>{}</Key><LastModified>2026-12-03T00:00:00.000Z</LastModified><Size>{}</Size><StorageClass>STANDARD</StorageClass></Contents>",
            xml_escape(key),
            body.len()
        ));
    }
    if truncated && let Some((last, _)) = page.last() {
        xml.push_str(&format!(
            "<NextContinuationToken>ct-{}</NextContinuationToken>",
            hex::encode(last.as_bytes())
        ));
    }
    xml.push_str("</ListBucketResult>");
    Answer::ok(
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, HeaderValue::from_static("application/xml"))],
            xml,
        )
            .into_response(),
    )
}
