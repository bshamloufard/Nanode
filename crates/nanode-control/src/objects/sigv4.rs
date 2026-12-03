//! AWS Signature Version 4 for S3, in its two forms: the `Authorization`
//! header and the presigned URL (query parameters).
//!
//! Written from the S3 API reference ("Signature Calculations for the
//! Authorization Header" and "Authenticating Requests: Using Query
//! Parameters") and checked against the examples published there (tests
//! below). Only what S3 needs is here: S3 paths are not normalised and
//! are encoded once, and the service name is always `s3`.
//!
//! Nothing here logs. A signature, a signing key or a presigned URL is a
//! credential.

use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::{Digest as _, Sha256};

/// The algorithm name in every signature.
pub const ALGORITHM: &str = "AWS4-HMAC-SHA256";
/// The service in the credential scope.
pub const SERVICE: &str = "s3";
/// The payload hash of a request whose body is not signed.
pub const UNSIGNED_PAYLOAD: &str = "UNSIGNED-PAYLOAD";
/// SHA-256 of nothing: the payload hash of a request without a body.
pub const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
/// The longest a presigned URL may live (seven days).
pub const MAX_PRESIGN_SECS: u64 = 604_800;

/// Who signs, and for which region.
#[derive(Clone, Copy)]
pub struct Credentials<'a> {
    /// The access key id; it appears in every signed request.
    pub access_key_id: &'a str,
    /// The secret key; it never leaves this process.
    pub secret_access_key: &'a str,
    /// The signing region.
    pub region: &'a str,
}

/// A request to sign. Header names are lower case; the `host` header must
/// be among them.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    /// `GET`, `PUT`, …
    pub method: &'a str,
    /// The path exactly as sent, already percent-encoded (see
    /// [`uri_encode`]).
    pub path: &'a str,
    /// Query parameters, not encoded. Order does not matter.
    pub query: &'a [(String, String)],
    /// The headers to sign, names lower case.
    pub headers: &'a [(String, String)],
    /// Hex SHA-256 of the body, [`EMPTY_SHA256`] or [`UNSIGNED_PAYLOAD`].
    pub payload_hash: &'a str,
}

/// `20130524T000000Z`.
pub fn amz_date(at: DateTime<Utc>) -> String {
    at.format("%Y%m%dT%H%M%SZ").to_string()
}

/// Hex SHA-256 of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// Percent-encode as S3 wants: every byte except `A-Z a-z 0-9 - _ . ~`
/// becomes `%XX` (upper case), and `/` is kept when `keep_slash` (object
/// key paths) and encoded otherwise (query names and values).
pub fn uri_encode(input: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if unreserved || (keep_slash && b == b'/') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The canonical query string: names and values encoded, then sorted by
/// name (and value, for repeated names).
pub fn canonical_query(query: &[(String, String)]) -> String {
    let mut pairs: Vec<(String, String)> = query
        .iter()
        .map(|(k, v)| (uri_encode(k, false), uri_encode(v, false)))
        .collect();
    pairs.sort();
    pairs
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

/// A header value as it is signed: trimmed, inner runs of spaces made one.
fn canonical_header_value(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The canonical request and the `SignedHeaders` list.
pub fn canonical_request(req: &Request<'_>) -> (String, String) {
    let mut headers: Vec<(String, String)> = req
        .headers
        .iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), canonical_header_value(v)))
        .collect();
    headers.sort();
    let canonical_headers: String = headers.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let signed_headers = headers
        .iter()
        .map(|(k, _)| k.as_str())
        .collect::<Vec<_>>()
        .join(";");
    let canonical = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        req.method,
        req.path,
        canonical_query(req.query),
        canonical_headers,
        signed_headers,
        req.payload_hash
    );
    (canonical, signed_headers)
}

/// `20130524/us-east-1/s3/aws4_request`.
pub fn scope(at: DateTime<Utc>, region: &str) -> String {
    format!("{}/{region}/{SERVICE}/aws4_request", at.format("%Y%m%d"))
}

/// The string to sign for a canonical request.
pub fn string_to_sign(at: DateTime<Utc>, region: &str, canonical_request: &str) -> String {
    format!(
        "{ALGORITHM}\n{}\n{}\n{}",
        amz_date(at),
        scope(at, region),
        sha256_hex(canonical_request.as_bytes())
    )
}

fn hmac(key: &[u8], data: &str) -> [u8; 32] {
    // HMAC takes a key of any length, so this cannot fail.
    let mut mac = Hmac::<Sha256>::new_from_slice(key).unwrap_or_else(|_| unreachable!());
    mac.update(data.as_bytes());
    mac.finalize().into_bytes().into()
}

/// The signing key for a day, region and the `s3` service.
pub fn signing_key(secret_access_key: &str, at: DateTime<Utc>, region: &str) -> [u8; 32] {
    let k_date = hmac(
        format!("AWS4{secret_access_key}").as_bytes(),
        &at.format("%Y%m%d").to_string(),
    );
    let k_region = hmac(&k_date, region);
    let k_service = hmac(&k_region, SERVICE);
    hmac(&k_service, "aws4_request")
}

/// The hex signature of a request at `at`.
pub fn signature(creds: &Credentials<'_>, req: &Request<'_>, at: DateTime<Utc>) -> String {
    let (canonical, _) = canonical_request(req);
    let to_sign = string_to_sign(at, creds.region, &canonical);
    hex::encode(hmac(
        &signing_key(creds.secret_access_key, at, creds.region),
        &to_sign,
    ))
}

/// The `Authorization` header for a request at `at`. The request's headers
/// must already hold `x-amz-date` (as [`amz_date`] of `at`) and, for S3,
/// `x-amz-content-sha256` equal to `payload_hash`.
pub fn authorization(creds: &Credentials<'_>, req: &Request<'_>, at: DateTime<Utc>) -> String {
    let (_, signed_headers) = canonical_request(req);
    format!(
        "{ALGORITHM} Credential={}/{},SignedHeaders={signed_headers},Signature={}",
        creds.access_key_id,
        scope(at, creds.region),
        signature(creds, req, at)
    )
}

/// A URL to presign.
#[derive(Debug, Clone, Copy)]
pub struct Presign<'a> {
    /// The method the URL is good for.
    pub method: &'a str,
    /// The path, already percent-encoded.
    pub path: &'a str,
    /// The `Host` the bearer will send (`host[:port]`).
    pub host: &'a str,
    /// Parameters the URL carries besides the signing ones, not encoded;
    /// they are signed too.
    pub query: &'a [(String, String)],
    /// Headers the bearer must send with exactly these values, besides
    /// `host` (lower-case names), such as `content-length`.
    pub headers: &'a [(String, String)],
    /// Normally [`UNSIGNED_PAYLOAD`].
    pub payload_hash: &'a str,
    /// Lifetime in seconds, capped at [`MAX_PRESIGN_SECS`].
    pub expires_secs: u64,
}

/// The query parameters of a presigned URL, `X-Amz-Signature` last. Among
/// headers only `host` and [`Presign::headers`] are signed; the bearer may
/// send others, which S3 refuses when they are `x-amz-*`.
pub fn presign(creds: &Credentials<'_>, url: &Presign<'_>, at: DateTime<Utc>) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = vec![("host".to_owned(), url.host.to_owned())];
    headers.extend(url.headers.iter().cloned());
    headers.sort();
    let signed_headers = headers
        .iter()
        .map(|(k, _)| k.as_str())
        .collect::<Vec<_>>()
        .join(";");
    let mut params: Vec<(String, String)> = url.query.to_vec();
    params.extend([
        ("X-Amz-Algorithm".to_owned(), ALGORITHM.to_owned()),
        (
            "X-Amz-Credential".to_owned(),
            format!("{}/{}", creds.access_key_id, scope(at, creds.region)),
        ),
        ("X-Amz-Date".to_owned(), amz_date(at)),
        (
            "X-Amz-Expires".to_owned(),
            url.expires_secs.clamp(1, MAX_PRESIGN_SECS).to_string(),
        ),
        ("X-Amz-SignedHeaders".to_owned(), signed_headers),
    ]);
    let sig = signature(
        creds,
        &Request {
            method: url.method,
            path: url.path,
            query: &params,
            headers: &headers,
            payload_hash: url.payload_hash,
        },
        at,
    );
    params.push(("X-Amz-Signature".to_owned(), sig));
    params
}

/// Join query parameters into a URL query string, encoded as they are
/// signed.
pub fn query_string(params: &[(String, String)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", uri_encode(k, false), uri_encode(v, false)))
        .collect::<Vec<_>>()
        .join("&")
}

#[cfg(test)]
mod tests {
    //! The examples of the S3 API reference, which sign for the bucket
    //! `examplebucket` in `us-east-1` at 2013-05-24T00:00:00Z with AWS's
    //! documented example credentials (they contain the word EXAMPLE and
    //! open no account).

    use super::*;

    const EXAMPLE_KEY_ID: &str = "AKIAIOSFODNN7EXAMPLE";
    const EXAMPLE_SECRET: &str = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
    const HOST: &str = "examplebucket.s3.amazonaws.com";

    fn creds() -> Credentials<'static> {
        Credentials {
            access_key_id: EXAMPLE_KEY_ID,
            secret_access_key: EXAMPLE_SECRET,
            region: "us-east-1",
        }
    }

    fn at() -> DateTime<Utc> {
        "2013-05-24T00:00:00Z".parse().unwrap()
    }

    fn h(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn example_presign(expires_secs: u64) -> Presign<'static> {
        Presign {
            method: "GET",
            path: "/test.txt",
            host: HOST,
            query: &[],
            headers: &[],
            payload_hash: UNSIGNED_PAYLOAD,
            expires_secs,
        }
    }

    fn check(req: Request<'_>, canonical_hash: &str, sig: &str, signed_headers: &str) {
        let (canonical, signed) = canonical_request(&req);
        assert_eq!(sha256_hex(canonical.as_bytes()), canonical_hash, "{canonical}");
        assert_eq!(signed, signed_headers);
        assert_eq!(signature(&creds(), &req, at()), sig);
        assert_eq!(
            authorization(&creds(), &req, at()),
            format!(
                "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request,\
                 SignedHeaders={signed_headers},Signature={sig}"
            )
        );
    }

    #[test]
    fn get_object_example() {
        let headers = h(&[
            ("host", HOST),
            ("range", "bytes=0-9"),
            ("x-amz-content-sha256", EMPTY_SHA256),
            ("x-amz-date", "20130524T000000Z"),
        ]);
        check(
            Request {
                method: "GET",
                path: "/test.txt",
                query: &[],
                headers: &headers,
                payload_hash: EMPTY_SHA256,
            },
            "7344ae5b7ee6c3e7e6b0fe0640412a37625d1fbfff95c48bbb2dc43964946972",
            "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41",
            "host;range;x-amz-content-sha256;x-amz-date",
        );
    }

    #[test]
    fn put_object_example() {
        let body_hash = sha256_hex(b"Welcome to Amazon S3.");
        assert_eq!(
            body_hash,
            "44ce7dd67c959e0d3524ffac1771dfbba87d2b6b4b4e99e42034a8b803f8b072"
        );
        let headers = h(&[
            ("date", "Fri, 24 May 2013 00:00:00 GMT"),
            ("host", HOST),
            ("x-amz-content-sha256", &body_hash),
            ("x-amz-date", "20130524T000000Z"),
            ("x-amz-storage-class", "REDUCED_REDUNDANCY"),
        ]);
        let path = format!("/{}", uri_encode("test$file.text", true));
        assert_eq!(path, "/test%24file.text");
        check(
            Request {
                method: "PUT",
                path: &path,
                query: &[],
                headers: &headers,
                payload_hash: &body_hash,
            },
            "9e0e90d9c76de8fa5b200d8c849cd5b8dc7a3be3951ddb7f6a76b4158342019d",
            "98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd",
            "date;host;x-amz-content-sha256;x-amz-date;x-amz-storage-class",
        );
    }

    #[test]
    fn get_bucket_lifecycle_example() {
        let headers = h(&[
            ("host", HOST),
            ("x-amz-content-sha256", EMPTY_SHA256),
            ("x-amz-date", "20130524T000000Z"),
        ]);
        check(
            Request {
                method: "GET",
                path: "/",
                query: &h(&[("lifecycle", "")]),
                headers: &headers,
                payload_hash: EMPTY_SHA256,
            },
            "9766c798316ff2757b517bc739a67f6213b4ab36dd5da2f94eaebf79c77395ca",
            "fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543",
            "host;x-amz-content-sha256;x-amz-date",
        );
    }

    #[test]
    fn list_objects_example_in_either_query_order() {
        let headers = h(&[
            ("host", HOST),
            ("x-amz-content-sha256", EMPTY_SHA256),
            ("x-amz-date", "20130524T000000Z"),
        ]);
        for query in [
            h(&[("max-keys", "2"), ("prefix", "J")]),
            h(&[("prefix", "J"), ("max-keys", "2")]),
        ] {
            check(
                Request {
                    method: "GET",
                    path: "/",
                    query: &query,
                    headers: &headers,
                    payload_hash: EMPTY_SHA256,
                },
                "df57d21db20da04d7fa30298dd4488ba3a2b47ca3a489c74750e0f1e7df1b9b7",
                "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7",
                "host;x-amz-content-sha256;x-amz-date",
            );
        }
    }

    #[test]
    fn presigned_url_example() {
        let params = presign(&creds(), &example_presign(86_400), at());
        // The canonical request of the example, rebuilt from the parameters
        // without the signature.
        let unsigned: Vec<_> = params[..params.len() - 1].to_vec();
        let headers = h(&[("host", HOST)]);
        let (canonical, _) = canonical_request(&Request {
            method: "GET",
            path: "/test.txt",
            query: &unsigned,
            headers: &headers,
            payload_hash: UNSIGNED_PAYLOAD,
        });
        assert_eq!(
            sha256_hex(canonical.as_bytes()),
            "3bfa292879f6447bbcda7001decf97f4a54dc650c8942174ae0a9121cf58ad04"
        );
        assert_eq!(
            query_string(&params),
            "X-Amz-Algorithm=AWS4-HMAC-SHA256\
             &X-Amz-Credential=AKIAIOSFODNN7EXAMPLE%2F20130524%2Fus-east-1%2Fs3%2Faws4_request\
             &X-Amz-Date=20130524T000000Z&X-Amz-Expires=86400&X-Amz-SignedHeaders=host\
             &X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"
        );
    }

    #[test]
    fn encoding_follows_s3_rules() {
        assert_eq!(uri_encode("a b+c/d~e_f.g-h", true), "a%20b%2Bc/d~e_f.g-h");
        assert_eq!(uri_encode("a/b", false), "a%2Fb");
        assert_eq!(uri_encode("é", true), "%C3%A9");
        assert_eq!(canonical_header_value("  a   b  c "), "a b c");
        assert_eq!(
            canonical_query(&h(&[("b", "2"), ("a", "x/y"), ("a", "1")])),
            "a=1&a=x%2Fy&b=2"
        );
    }

    #[test]
    fn presign_caps_the_lifetime() {
        let params = presign(&creds(), &example_presign(10_000_000), at());
        let expires = params.iter().find(|(k, _)| k == "X-Amz-Expires").unwrap();
        assert_eq!(expires.1, "604800");
    }
}
