//! The S3 client against the fake S3 (`nanode_fakes::s3`), which checks
//! Signature Version 4 on every request. Fake-only: these show that the
//! client and the fake agree with each other and with the published
//! signing examples, not that Supabase Storage accepts them.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use chrono::Utc;
use futures_util::StreamExt as _;
use nanode_control::objects::s3::S3Store;
use nanode_control::objects::sigv4::{self, Credentials, Request};
use nanode_control::objects::{ObjectError, ObjectStore};
use nanode_fakes::s3::{FakeS3, FakeS3Config};
use nanode_proto::Secret;
use sha2::{Digest as _, Sha256};
use url::Url;

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

async fn fake(cfg: FakeS3Config) -> FakeS3 {
    FakeS3::start(cfg).await.expect("fake S3 starts")
}

fn client_at(fake: &FakeS3, endpoint: &str) -> S3Store {
    S3Store::from_parts(
        &Url::parse(endpoint).unwrap(),
        fake.region(),
        fake.bucket(),
        fake.access_key_id(),
        Secret::new(fake.secret_access_key()),
        http(),
    )
    .unwrap()
}

fn client(fake: &FakeS3) -> S3Store {
    client_at(fake, fake.endpoint().as_str())
}

/// Sign a request by hand, as the client would, and send it as given.
/// `sign_path`, `sign_query` and `sign_headers` are what the signature
/// covers; `path`, `query` and `headers` what is sent.
struct Hand<'a> {
    fake: &'a FakeS3,
    method: &'a str,
    sign_path: String,
    sign_query: Vec<(String, String)>,
    sign_headers: Vec<(String, String)>,
    path: String,
    query: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    secret: String,
}

impl<'a> Hand<'a> {
    fn get(fake: &'a FakeS3, key: &str) -> Self {
        let path = format!("{}/{}/{key}", fake.endpoint().path(), fake.bucket());
        Self {
            fake,
            method: "GET",
            sign_path: path.clone(),
            sign_query: Vec::new(),
            sign_headers: Vec::new(),
            path,
            query: Vec::new(),
            headers: Vec::new(),
            secret: fake.secret_access_key().to_owned(),
        }
    }

    async fn send(self) -> u16 {
        let now = Utc::now();
        let host = format!(
            "{}:{}",
            self.fake.endpoint().host_str().unwrap(),
            self.fake.endpoint().port().unwrap()
        );
        let base = vec![
            ("host".to_owned(), host),
            ("x-amz-content-sha256".to_owned(), sigv4::EMPTY_SHA256.to_owned()),
            ("x-amz-date".to_owned(), sigv4::amz_date(now)),
        ];
        let mut signed = base.clone();
        signed.extend(self.sign_headers.clone());
        let auth = sigv4::authorization(
            &Credentials {
                access_key_id: self.fake.access_key_id(),
                secret_access_key: &self.secret,
                region: self.fake.region(),
            },
            &Request {
                method: self.method,
                path: &self.sign_path,
                query: &self.sign_query,
                headers: &signed,
                payload_hash: sigv4::EMPTY_SHA256,
            },
            now,
        );
        let mut url = format!("http://{}{}", signed[0].1, self.path);
        if !self.query.is_empty() {
            url = format!("{url}?{}", sigv4::query_string(&self.query));
        }
        let mut rb = http()
            .request(self.method.parse().unwrap(), url)
            .header("authorization", auth);
        for (k, v) in base.iter().skip(1).chain(self.headers.iter()) {
            rb = rb.header(k, v);
        }
        rb.send().await.unwrap().status().as_u16()
    }
}

#[tokio::test]
async fn every_operation_with_and_without_a_trailing_slash() {
    let fake = fake(FakeS3Config::default()).await;
    let endpoint = fake.endpoint().as_str().trim_end_matches('/').to_owned();
    for (i, endpoint) in [endpoint.clone(), format!("{endpoint}/")].iter().enumerate() {
        let s3 = client_at(&fake, endpoint);
        let key = format!("capsules/u/t{i}/manifests/1.json");
        s3.put(&key, Bytes::from_static(b"{\"n\":1}"), "application/json")
            .await
            .unwrap();
        assert_eq!(fake.object(&key).unwrap(), Bytes::from_static(b"{\"n\":1}"));
        assert_eq!(s3.head(&key).await.unwrap().unwrap().bytes, 7);
        let body: Vec<u8> = s3
            .get(&key)
            .await
            .unwrap()
            .map(|c| c.unwrap().to_vec())
            .concat()
            .await;
        assert_eq!(body, b"{\"n\":1}");
        let page = s3.list(&format!("capsules/u/t{i}/"), None).await.unwrap();
        assert_eq!(page.objects.len(), 1);
        assert_eq!(page.objects[0].key, key);
        assert_eq!(page.next, None);
        s3.delete(&key).await.unwrap();
        assert_eq!(s3.head(&key).await.unwrap(), None);
        s3.delete(&key).await.unwrap();
        assert_eq!(s3.get(&key).await.err(), Some(ObjectError::NotFound));
    }
    // Every request was signed in the header, and none was refused for it.
    let requests = fake.requests();
    assert_eq!(requests.len(), 16);
    assert!(
        requests.iter().all(|r| !r.presigned && r.status != 403),
        "{requests:?}"
    );
}

#[tokio::test]
async fn keys_with_awkward_characters_round_trip() {
    let fake = fake(FakeS3Config::default()).await;
    let s3 = client(&fake);
    for key in ["a b/c+d", "x/ü~(1).json", "q/semi;colon=eq&amp"] {
        s3.put(key, Bytes::from_static(b"1"), "text/plain").await.unwrap();
        assert!(fake.object(key).is_some(), "{key}");
        assert_eq!(s3.head(key).await.unwrap().unwrap().bytes, 1);
        let listed = s3.list(key, None).await.unwrap();
        assert_eq!(listed.objects[0].key, key);
    }
}

#[tokio::test]
async fn listing_continues_past_one_page() {
    let fake = fake(FakeS3Config {
        page_size: 3,
        ..FakeS3Config::default()
    })
    .await;
    let s3 = client(&fake);
    for n in 0..8 {
        fake.put_object(&format!("p/{n}"), vec![0u8; n]);
    }
    fake.put_object("q/other", "x");
    let mut keys = Vec::new();
    let mut next = None;
    let mut pages = 0;
    loop {
        let page = s3.list("p/", next).await.unwrap();
        pages += 1;
        keys.extend(page.objects.iter().map(|o| (o.key.clone(), o.bytes)));
        next = page.next;
        if next.is_none() {
            break;
        }
    }
    assert_eq!(pages, 3);
    assert_eq!(
        keys,
        (0..8).map(|n| (format!("p/{n}"), n as u64)).collect::<Vec<_>>()
    );
}

const MIB: usize = 1024 * 1024;

#[tokio::test]
async fn a_20_mib_object_streams_both_ways() {
    let fake = fake(FakeS3Config::default()).await;
    let s3 = client(&fake);
    let key = "capsules/u/t/blobs/big";
    let total = 20 * MIB;
    let chunk = 64 * 1024;

    // Up: a body made one chunk at a time as the connection takes it.
    let produced = Arc::new(AtomicU64::new(0));
    let counter = produced.clone();
    let body = futures_util::stream::iter(0..total / chunk).map(move |i| {
        counter.fetch_add(chunk as u64, Ordering::SeqCst);
        Ok::<_, std::io::Error>(Bytes::from(vec![(i % 251) as u8; chunk]))
    });
    let url = s3
        .presign_put(key, total as u64, None, Duration::from_secs(900))
        .unwrap();
    let status = http()
        .put(url)
        .header(reqwest::header::CONTENT_LENGTH, total)
        .body(reqwest::Body::wrap_stream(body))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, 200);
    assert_eq!(produced.load(Ordering::SeqCst), total as u64);
    let stored = fake.object(key).unwrap();
    assert_eq!(stored.len(), total);
    let last = fake.requests().pop().unwrap();
    assert!(last.presigned);
    assert_eq!(last.content_length, Some(total as u64));

    // Down: hashed chunk by chunk, none of them near the whole.
    let mut stream = s3.get(key).await.unwrap();
    let mut hasher = Sha256::new();
    let (mut seen, mut chunks, mut largest) = (0usize, 0usize, 0usize);
    while let Some(c) = stream.next().await {
        let c = c.unwrap();
        seen += c.len();
        chunks += 1;
        largest = largest.max(c.len());
        hasher.update(&c);
    }
    assert_eq!(seen, total);
    assert!(chunks > 20, "{chunks} chunks");
    assert!(largest <= MIB, "largest chunk {largest}");
    assert_eq!(hasher.finalize().to_vec(), Sha256::digest(&stored).to_vec());
}

#[tokio::test]
async fn presigned_urls_work_for_their_key_and_method_only() {
    let fake = fake(FakeS3Config::default()).await;
    let s3 = client(&fake);
    let put = s3.presign_put("k/one", 3, None, Duration::from_secs(60)).unwrap();
    assert_eq!(http().put(&put).body("abc").send().await.unwrap().status(), 200);
    assert_eq!(fake.object("k/one").unwrap(), Bytes::from_static(b"abc"));

    // Used as a GET, or for another key: refused.
    assert_eq!(http().get(&put).send().await.unwrap().status(), 403);
    let elsewhere = put.replace("/k/one?", "/k/two?");
    assert_eq!(
        http().put(&elsewhere).body("xyz").send().await.unwrap().status(),
        403
    );
    assert!(fake.object("k/two").is_none());

    let get = s3.presign_get("k/one", Duration::from_secs(60), None).unwrap();
    let r = http().get(&get).header("range", "bytes=1-").send().await.unwrap();
    assert_eq!(r.status(), 206);
    assert_eq!(r.bytes().await.unwrap(), Bytes::from_static(b"bc"));
    // A GET URL cannot write.
    assert_eq!(http().put(&get).body("zzz").send().await.unwrap().status(), 403);
    // A changed expiry is a changed signature.
    let longer = get.replace("X-Amz-Expires=60", "X-Amz-Expires=600");
    assert_eq!(http().get(&longer).send().await.unwrap().status(), 403);

    // Past its lifetime: refused.
    fake.advance_clock(Duration::from_secs(61));
    assert_eq!(http().get(&get).send().await.unwrap().status(), 403);
    assert_eq!(http().put(&put).body("abc").send().await.unwrap().status(), 403);
    let expired = fake.requests().pop().unwrap();
    assert!(expired.presigned);
    assert_eq!(expired.error.as_deref(), Some("AccessDenied"));
}

#[tokio::test]
async fn the_fake_refuses_what_was_not_signed() {
    let fake = fake(FakeS3Config::default()).await;
    fake.put_object("a", "alpha");
    fake.put_object("b", "beta");

    // Signed as it is sent: accepted.
    assert_eq!(Hand::get(&fake, "a").send().await, 200);

    // A changed path.
    let mut h = Hand::get(&fake, "a");
    h.path = h.path.replace("/a", "/b");
    assert_eq!(h.send().await, 403);

    // A changed query.
    let bucket = format!("{}/{}", fake.endpoint().path(), fake.bucket());
    let list = |prefix: &str| {
        vec![
            ("list-type".to_owned(), "2".to_owned()),
            ("prefix".to_owned(), prefix.to_owned()),
        ]
    };
    let mut h = Hand::get(&fake, "");
    h.sign_path = bucket.clone();
    h.path = bucket.clone();
    h.sign_query = list("a");
    h.query = list("a");
    assert_eq!(h.send().await, 200);
    let mut h = Hand::get(&fake, "");
    h.sign_path = bucket.clone();
    h.path = bucket;
    h.sign_query = list("a");
    h.query = list("b");
    assert_eq!(h.send().await, 403);

    // A changed signed header.
    let mut h = Hand::get(&fake, "a");
    h.sign_headers = vec![("range".to_owned(), "bytes=0-1".to_owned())];
    h.headers = vec![("range".to_owned(), "bytes=0-1".to_owned())];
    assert_eq!(h.send().await, 206);
    let mut h = Hand::get(&fake, "a");
    h.sign_headers = vec![("range".to_owned(), "bytes=0-1".to_owned())];
    h.headers = vec![("range".to_owned(), "bytes=0-3".to_owned())];
    assert_eq!(h.send().await, 403);

    // An x-amz header sent but not signed.
    let mut h = Hand::get(&fake, "a");
    h.headers = vec![("x-amz-meta-note".to_owned(), "hi".to_owned())];
    assert_eq!(h.send().await, 403);

    // The wrong secret.
    let mut h = Hand::get(&fake, "a");
    h.secret = "nanode-dummy-wrong".to_owned();
    assert_eq!(h.send().await, 403);

    // No signature at all.
    let url = format!("{}/{}/a", fake.endpoint(), fake.bucket());
    assert_eq!(http().get(url).send().await.unwrap().status(), 403);

    // A client with the wrong secret gets a Forbidden that names no secret.
    let wrong = S3Store::from_parts(
        fake.endpoint(),
        fake.region(),
        fake.bucket(),
        fake.access_key_id(),
        Secret::new("nanode-dummy-wrong"),
        http(),
    )
    .unwrap();
    match wrong.head("a").await {
        Err(ObjectError::Forbidden(why)) => {
            assert!(why.contains("403"), "{why}");
            assert!(!why.contains("nanode-dummy"), "{why}");
        }
        other => panic!("expected Forbidden, got {other:?}"),
    }
}

#[tokio::test]
async fn an_object_over_the_size_limit_is_refused() {
    let fake = fake(FakeS3Config {
        max_object_bytes: 1024,
        ..FakeS3Config::default()
    })
    .await;
    let s3 = client(&fake);
    assert_eq!(
        s3.put("small", Bytes::from(vec![1u8; 1024]), "application/octet-stream")
            .await,
        Ok(())
    );
    assert_eq!(
        s3.put("big", Bytes::from(vec![1u8; 1025]), "application/octet-stream")
            .await,
        Err(ObjectError::TooLarge)
    );
    let url = s3
        .presign_put("big", 4096, None, Duration::from_secs(60))
        .unwrap();
    let r = http().put(url).body(vec![0u8; 4096]).send().await.unwrap();
    assert_eq!(r.status(), 413);
    assert!(r.text().await.unwrap().contains("<Code>EntityTooLarge</Code>"));
    assert!(fake.object("big").is_none());
}

#[tokio::test]
async fn checksum_headers_are_ignored() {
    let fake = fake(FakeS3Config::default()).await;
    let s3 = client(&fake);
    let url = s3.presign_put("c", 4, None, Duration::from_secs(60)).unwrap();
    let r = http()
        .put(url)
        .header("x-amz-checksum-crc32", "AAAAAA==")
        .header("content-md5", "not-a-real-md5")
        .body("data")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(fake.object("c").unwrap(), Bytes::from_static(b"data"));
}

#[tokio::test]
async fn a_presigned_put_takes_only_the_size_it_was_signed_for() {
    let fake = fake(FakeS3Config::default()).await;
    let s3 = client(&fake);
    let url = s3
        .presign_put("k/sized", 3, None, Duration::from_secs(60))
        .unwrap();

    // Longer, shorter, or with no length at all (a chunked body): refused.
    for body in ["abcd", "ab"] {
        let r = http().put(&url).body(body).send().await.unwrap();
        assert_eq!(r.status(), 403, "{body}");
    }
    let chunked = futures_util::stream::iter([Ok::<_, std::io::Error>(Bytes::from_static(b"abc"))]);
    let r = http()
        .put(&url)
        .body(reqwest::Body::wrap_stream(chunked))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    assert!(fake.object("k/sized").is_none());

    // The size it was signed for: stored.
    assert_eq!(http().put(&url).body("abc").send().await.unwrap().status(), 200);
    assert_eq!(fake.object("k/sized").unwrap(), Bytes::from_static(b"abc"));
}

/// An upload URL signed for a media type takes a body sent with exactly
/// that `Content-Type`; anything else is a signature failure, as on S3.
/// A download URL signed with a response type and `attachment` is answered
/// with them.
#[tokio::test]
async fn a_presigned_put_takes_only_the_type_it_was_signed_for() {
    let fake = fake(FakeS3Config::default()).await;
    let s3 = client(&fake);
    let url = s3
        .presign_put("k/typed", 3, Some("video/mp4"), Duration::from_secs(60))
        .unwrap();
    for sent in [Some("text/html"), Some("video/mp4; x=1"), None] {
        let mut rb = http().put(&url).body("abc");
        if let Some(t) = sent {
            rb = rb.header("content-type", t);
        }
        let r = rb.send().await.unwrap();
        assert_eq!(r.status(), 403, "{sent:?}");
        assert!(fake.object("k/typed").is_none(), "{sent:?}");
    }
    let r = http()
        .put(&url)
        .header("content-type", "video/mp4")
        .body("abc")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);

    let get = s3
        .presign_get("k/typed", Duration::from_secs(60), Some("video/mp4"))
        .unwrap();
    let r = http().get(&get).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-type"], "video/mp4");
    assert_eq!(r.headers()["content-disposition"], "attachment");
    // The response type is signed: changing it breaks the URL.
    let html = get.replace("video%2Fmp4", "text%2Fhtml");
    assert_ne!(html, get);
    assert_eq!(http().get(&html).send().await.unwrap().status(), 403);
    // Without overrides the stored type is answered.
    let plain = s3.presign_get("k/typed", Duration::from_secs(60), None).unwrap();
    let r = http().get(&plain).send().await.unwrap();
    assert_eq!(r.headers()["content-type"], "video/mp4");
    assert!(r.headers().get("content-disposition").is_none());
}
