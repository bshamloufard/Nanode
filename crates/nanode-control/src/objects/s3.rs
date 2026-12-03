//! The S3 client: [`ObjectStore`] over an S3-compatible bucket, path-style
//! (`{endpoint}/{bucket}/{key}`), every request signed with Signature
//! Version 4 ([`super::sigv4`]).
//!
//! The endpoint may carry a path prefix (Supabase Storage serves S3 under
//! `/storage/v1/s3`); it is kept, with or without a trailing slash.
//!
//! No error this module returns carries a credential, a signature or a
//! presigned URL: errors name the status and S3's error code only, and
//! transport errors are stripped of their URL.

use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::Utc;
use nanode_proto::Secret;
use reqwest::{Method, StatusCode};
use url::Url;

use super::sigv4::{self, Credentials, Presign, Request};
use super::{ByteStream, ListPage, ObjectError, ObjectInfo, ObjectStore};
use crate::config::S3Config;

/// How long a request other than a GET body may take in all.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a GET body may go without a chunk.
const CHUNK_TIMEOUT: Duration = Duration::from_secs(60);

/// A bucket behind an S3 endpoint.
pub struct S3Store {
    http: reqwest::Client,
    /// `scheme://host[:port]`, no path.
    origin: String,
    /// What requests carry in `Host`: `host[:port]`, the port only when it
    /// is not the scheme's default (as the HTTP client sends it).
    host: String,
    /// The endpoint's path without a trailing slash, possibly empty
    /// (`/storage/v1/s3`).
    prefix: String,
    bucket: String,
    region: String,
    access_key_id: String,
    secret_access_key: Secret,
}

impl std::fmt::Debug for S3Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3Store")
            .field("origin", &self.origin)
            .field("prefix", &self.prefix)
            .field("bucket", &self.bucket)
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

impl S3Store {
    /// A client for the bucket `config` names. `http` must not follow
    /// redirects.
    pub fn new(config: &S3Config, http: reqwest::Client) -> Result<Self, ObjectError> {
        Self::from_parts(
            &config.endpoint,
            &config.region,
            &config.bucket,
            &config.access_key_id,
            config.secret_access_key.clone(),
            http,
        )
    }

    /// A client from its parts, for tests that have no [`S3Config`].
    pub fn from_parts(
        endpoint: &Url,
        region: &str,
        bucket: &str,
        access_key_id: &str,
        secret_access_key: Secret,
        http: reqwest::Client,
    ) -> Result<Self, ObjectError> {
        let Some(host_name) = endpoint.host_str() else {
            return Err(ObjectError::Other("the S3 endpoint has no host".to_owned()));
        };
        if !matches!(endpoint.scheme(), "http" | "https") {
            return Err(ObjectError::Other(
                "the S3 endpoint must be http or https".to_owned(),
            ));
        }
        if bucket.is_empty() || region.is_empty() || access_key_id.is_empty() {
            return Err(ObjectError::Other(
                "the S3 bucket, region and access key id must be set".to_owned(),
            ));
        }
        // `Url::port` is `None` for the scheme's default port, which is when
        // the HTTP client leaves the port out of `Host` too.
        let host = match endpoint.port() {
            Some(port) => format!("{host_name}:{port}"),
            None => host_name.to_owned(),
        };
        Ok(Self {
            http,
            origin: format!("{}://{host}", endpoint.scheme()),
            host,
            prefix: endpoint.path().trim_end_matches('/').to_owned(),
            bucket: bucket.to_owned(),
            region: region.to_owned(),
            access_key_id: access_key_id.to_owned(),
            secret_access_key,
        })
    }

    fn creds(&self) -> Credentials<'_> {
        Credentials {
            access_key_id: &self.access_key_id,
            secret_access_key: self.secret_access_key.expose(),
            region: &self.region,
        }
    }

    /// The encoded path of a key, or of the bucket when `key` is `None`.
    fn path(&self, key: Option<&str>) -> String {
        let bucket = sigv4::uri_encode(&self.bucket, false);
        match key {
            Some(key) => format!("{}/{bucket}/{}", self.prefix, sigv4::uri_encode(key, true)),
            None => format!("{}/{bucket}", self.prefix),
        }
    }

    fn url(&self, path: &str, query: &[(String, String)]) -> Result<Url, ObjectError> {
        let mut url = format!("{}{path}", self.origin);
        if !query.is_empty() {
            url.push('?');
            url.push_str(&sigv4::query_string(query));
        }
        Url::parse(&url).map_err(|_| ObjectError::Other("could not build a storage URL".to_owned()))
    }

    /// Send a request signed in the `Authorization` header.
    async fn send(
        &self,
        method: Method,
        key: Option<&str>,
        query: &[(String, String)],
        body: Option<(Bytes, &str)>,
    ) -> Result<reqwest::Response, ObjectError> {
        let now = Utc::now();
        let path = self.path(key);
        let payload_hash = match &body {
            Some((bytes, _)) => sigv4::sha256_hex(bytes),
            None => sigv4::EMPTY_SHA256.to_owned(),
        };
        let mut headers = vec![
            ("host".to_owned(), self.host.clone()),
            ("x-amz-content-sha256".to_owned(), payload_hash.clone()),
            ("x-amz-date".to_owned(), sigv4::amz_date(now)),
        ];
        if let Some((_, content_type)) = &body {
            headers.push(("content-type".to_owned(), (*content_type).to_owned()));
        }
        let authorization = sigv4::authorization(
            &self.creds(),
            &Request {
                method: method.as_str(),
                path: &path,
                query,
                headers: &headers,
                payload_hash: &payload_hash,
            },
            now,
        );
        let mut rb = self.http.request(method.clone(), self.url(&path, query)?);
        for (name, value) in headers.iter().filter(|(n, _)| n != "host") {
            rb = rb.header(name, value);
        }
        rb = rb.header(reqwest::header::AUTHORIZATION, authorization);
        if let Some((bytes, _)) = body {
            rb = rb.body(bytes);
        }
        if method != Method::GET {
            rb = rb.timeout(REQUEST_TIMEOUT);
        }
        rb.send().await.map_err(transport)
    }

    fn presign(
        &self,
        method: &str,
        key: &str,
        query: &[(String, String)],
        headers: &[(String, String)],
        ttl: Duration,
    ) -> Result<String, ObjectError> {
        let path = self.path(Some(key));
        let params = sigv4::presign(
            &self.creds(),
            &Presign {
                method,
                path: &path,
                host: &self.host,
                query,
                headers,
                payload_hash: sigv4::UNSIGNED_PAYLOAD,
                expires_secs: ttl.as_secs().max(1),
            },
            Utc::now(),
        );
        Ok(self.url(&path, &params)?.into())
    }
}

/// A transport failure, without the URL (which may be presigned).
fn transport(e: reqwest::Error) -> ObjectError {
    ObjectError::Transient(e.without_url().to_string())
}

/// What a non-success answer means. Reads S3's error `Code`, never the
/// message, which may echo the request.
async fn failure(resp: reqwest::Response) -> ObjectError {
    let status = resp.status();
    let code = match resp.text().await {
        Ok(body) => xml::first(&body, "Code").map(xml::unescape).unwrap_or_default(),
        Err(_) => String::new(),
    };
    let what = if code.is_empty() {
        format!("HTTP {}", status.as_u16())
    } else {
        format!("HTTP {} {code}", status.as_u16())
    };
    match status {
        StatusCode::NOT_FOUND => ObjectError::NotFound,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => ObjectError::Forbidden(what),
        StatusCode::PAYLOAD_TOO_LARGE => ObjectError::TooLarge,
        StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS => ObjectError::Transient(what),
        s if s.is_server_error() => ObjectError::Transient(what),
        _ => ObjectError::Other(what),
    }
}

#[async_trait]
impl ObjectStore for S3Store {
    async fn head(&self, key: &str) -> Result<Option<ObjectInfo>, ObjectError> {
        let resp = self.send(Method::HEAD, Some(key), &[], None).await?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(failure(resp).await);
        }
        // The header itself: the client reports a HEAD's body length as 0.
        let bytes = resp
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or_else(|| ObjectError::Other("HEAD answered without a Content-Length".to_owned()))?;
        Ok(Some(ObjectInfo {
            key: key.to_owned(),
            bytes,
        }))
    }

    async fn get(&self, key: &str) -> Result<ByteStream, ObjectError> {
        let resp = self.send(Method::GET, Some(key), &[], None).await?;
        if !resp.status().is_success() {
            return Err(failure(resp).await);
        }
        let chunks = futures_util::stream::unfold(Some(resp), |resp| async move {
            let mut resp = resp?;
            match tokio::time::timeout(CHUNK_TIMEOUT, resp.chunk()).await {
                Ok(Ok(Some(chunk))) => Some((Ok(chunk), Some(resp))),
                Ok(Ok(None)) => None,
                Ok(Err(e)) => Some((Err(transport(e)), None)),
                Err(_) => Some((
                    Err(ObjectError::Transient("storage stopped sending".to_owned())),
                    None,
                )),
            }
        });
        Ok(Box::pin(chunks))
    }

    async fn put(&self, key: &str, body: Bytes, content_type: &str) -> Result<(), ObjectError> {
        let resp = self
            .send(Method::PUT, Some(key), &[], Some((body, content_type)))
            .await?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(failure(resp).await)
        }
    }

    async fn delete(&self, key: &str) -> Result<(), ObjectError> {
        let resp = self.send(Method::DELETE, Some(key), &[], None).await?;
        if resp.status().is_success() || resp.status() == StatusCode::NOT_FOUND {
            Ok(())
        } else {
            Err(failure(resp).await)
        }
    }

    async fn list(&self, prefix: &str, continuation: Option<String>) -> Result<ListPage, ObjectError> {
        let mut query = vec![
            ("list-type".to_owned(), "2".to_owned()),
            ("prefix".to_owned(), prefix.to_owned()),
        ];
        if let Some(token) = continuation {
            query.push(("continuation-token".to_owned(), token));
        }
        let resp = self.send(Method::GET, None, &query, None).await?;
        if !resp.status().is_success() {
            return Err(failure(resp).await);
        }
        let body = resp.text().await.map_err(transport)?;
        xml::list_page(&body)
    }

    fn presign_get(&self, key: &str, ttl: Duration, attachment: Option<&str>) -> Result<String, ObjectError> {
        // Query parameters are signed: the bearer cannot change them.
        let query: Vec<(String, String)> = match attachment {
            Some(content_type) => vec![
                ("response-content-type".to_owned(), content_type.to_owned()),
                ("response-content-disposition".to_owned(), "attachment".to_owned()),
            ],
            None => Vec::new(),
        };
        self.presign("GET", key, &query, &[], ttl)
    }

    fn presign_put(
        &self,
        key: &str,
        bytes: u64,
        content_type: Option<&str>,
        ttl: Duration,
    ) -> Result<String, ObjectError> {
        // Naming the payload hash in the URL makes the server use it rather
        // than guess one for a body it streams.
        let query = [(
            "X-Amz-Content-Sha256".to_owned(),
            sigv4::UNSIGNED_PAYLOAD.to_owned(),
        )];
        // The length is signed, so a body of any other size is refused;
        // so is the type, when one is named: another (or none) is a
        // signature that does not match.
        let mut headers = vec![("content-length".to_owned(), bytes.to_string())];
        if let Some(content_type) = content_type {
            headers.push(("content-type".to_owned(), content_type.to_owned()));
        }
        self.presign("PUT", key, &query, &headers, ttl)
    }
}

/// Just enough XML for S3's answers: the elements of a ListObjectsV2
/// result and an error's `Code`. The documents are flat and known; no
/// general parser is needed.
pub(crate) mod xml {
    use super::{ListPage, ObjectError, ObjectInfo};

    /// The text of every `<tag>…</tag>` in `doc`, in order, still escaped.
    pub fn all<'a>(doc: &'a str, tag: &str) -> Vec<&'a str> {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        let mut out = Vec::new();
        let mut rest = doc;
        while let Some(start) = rest.find(&open) {
            let after = &rest[start + open.len()..];
            let Some(end) = after.find(&close) else { break };
            out.push(&after[..end]);
            rest = &after[end + close.len()..];
        }
        out
    }

    /// The first `<tag>…</tag>` in `doc`.
    pub fn first<'a>(doc: &'a str, tag: &str) -> Option<&'a str> {
        all(doc, tag).into_iter().next()
    }

    /// Undo XML escaping: the five named entities and numeric references.
    pub fn unescape(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut rest = s;
        while let Some(amp) = rest.find('&') {
            out.push_str(&rest[..amp]);
            let tail = &rest[amp..];
            let Some(semi) = tail.find(';') else {
                out.push_str(tail);
                return out;
            };
            let entity = &tail[1..semi];
            let decoded = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => entity
                    .strip_prefix("#x")
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                    .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                    .and_then(char::from_u32),
            };
            match decoded {
                Some(c) => {
                    out.push(c);
                    rest = &tail[semi + 1..];
                }
                None => {
                    out.push('&');
                    rest = &tail[1..];
                }
            }
        }
        out.push_str(rest);
        out
    }

    /// A `ListBucketResult` as a page.
    pub fn list_page(doc: &str) -> Result<ListPage, ObjectError> {
        let bad = |what: &str| ObjectError::Other(format!("unreadable listing: {what}"));
        let mut objects = Vec::new();
        for entry in all(doc, "Contents") {
            let key = first(entry, "Key").ok_or_else(|| bad("an entry without a Key"))?;
            let size = first(entry, "Size")
                .and_then(|s| s.trim().parse::<u64>().ok())
                .ok_or_else(|| bad("an entry without a Size"))?;
            objects.push(ObjectInfo {
                key: unescape(key),
                bytes: size,
            });
        }
        let truncated = first(doc, "IsTruncated").is_some_and(|t| t.trim() == "true");
        let next = if truncated {
            let token = first(doc, "NextContinuationToken")
                .map(unescape)
                .filter(|t| !t.is_empty())
                .ok_or_else(|| bad("truncated without a NextContinuationToken"))?;
            Some(token)
        } else {
            None
        };
        Ok(ListPage { objects, next })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn reads_a_listing() {
            let doc = r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>b</Name><Prefix>p/</Prefix>
<Contents><Key>p/a&amp;b</Key><LastModified>2026-12-03T00:00:00.000Z</LastModified><Size>12</Size></Contents>
<Contents><Key>p/&#x41;&#66;</Key><Size>0</Size></Contents>
<IsTruncated>true</IsTruncated><NextContinuationToken>tok&lt;1&gt;</NextContinuationToken></ListBucketResult>"#;
            let page = list_page(doc).unwrap();
            assert_eq!(
                page.objects,
                vec![
                    ObjectInfo {
                        key: "p/a&b".into(),
                        bytes: 12
                    },
                    ObjectInfo {
                        key: "p/AB".into(),
                        bytes: 0
                    },
                ]
            );
            assert_eq!(page.next.as_deref(), Some("tok<1>"));
            let last =
                list_page("<ListBucketResult><IsTruncated>false</IsTruncated></ListBucketResult>").unwrap();
            assert_eq!(last, ListPage::default());
            assert!(
                list_page("<ListBucketResult><IsTruncated>true</IsTruncated></ListBucketResult>").is_err()
            );
        }

        #[test]
        fn unescapes_what_it_knows() {
            assert_eq!(
                unescape("a &amp; b &quot;c&apos; &unknown; &"),
                "a & b \"c' &unknown; &"
            );
            assert_eq!(
                first("<Error><Code>NoSuchKey</Code></Error>", "Code"),
                Some("NoSuchKey")
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(endpoint: &str) -> S3Store {
        S3Store::from_parts(
            &Url::parse(endpoint).unwrap(),
            "local",
            "capsules",
            "ak-1",
            Secret::new("nanode-dummy-secret"),
            reqwest::Client::new(),
        )
        .unwrap()
    }

    #[test]
    fn the_endpoint_prefix_is_kept_with_or_without_a_trailing_slash() {
        for endpoint in [
            "http://127.0.0.1:54321/storage/v1/s3",
            "http://127.0.0.1:54321/storage/v1/s3/",
        ] {
            let s = store(endpoint);
            assert_eq!(s.host, "127.0.0.1:54321");
            assert_eq!(s.path(Some("a/b c")), "/storage/v1/s3/capsules/a/b%20c");
            assert_eq!(s.path(None), "/storage/v1/s3/capsules");
        }
        let bare = store("https://s3.example.test");
        assert_eq!(bare.host, "s3.example.test");
        assert_eq!(bare.path(Some("k")), "/capsules/k");
    }

    #[test]
    fn a_presigned_url_names_one_key_and_hides_the_secret() {
        let s = store("http://127.0.0.1:9000/storage/v1/s3/");
        let url = s
            .presign_put("capsules/u/t/blobs/ab", 7, None, Duration::from_secs(900))
            .unwrap();
        assert!(url.starts_with("http://127.0.0.1:9000/storage/v1/s3/capsules/capsules/u/t/blobs/ab?"));
        assert!(url.contains("X-Amz-Expires=900"));
        assert!(url.contains("X-Amz-Content-Sha256=UNSIGNED-PAYLOAD"));
        assert!(url.contains("X-Amz-SignedHeaders=content-length%3Bhost"));
        assert!(!url.contains("nanode-dummy-secret"));
        assert!(!format!("{s:?}").contains("nanode-dummy-secret"));

        // A media type is a signed header; response overrides are signed
        // query parameters.
        let typed = s
            .presign_put("k", 7, Some("video/mp4"), Duration::from_secs(900))
            .unwrap();
        assert!(typed.contains("X-Amz-SignedHeaders=content-length%3Bcontent-type%3Bhost"));
        let get = s
            .presign_get("k", Duration::from_secs(60), Some("image/png"))
            .unwrap();
        assert!(get.contains("response-content-type=image%2Fpng"), "{get}");
        assert!(get.contains("response-content-disposition=attachment"), "{get}");
    }
}
