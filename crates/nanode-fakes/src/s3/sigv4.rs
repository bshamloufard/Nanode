//! The fake's own check of Signature Version 4, written separately from
//! the control plane's signer so that one can catch the other's mistakes.
//! It checks what Supabase Storage checks (`signature-v4.ts` in
//! supabase/storage, read 2026-12-03): the algorithm, the credential scope
//! (key id, date matching the request date, region, `s3`), the clock skew
//! of header-signed requests (15 minutes), the lifetime of a presigned URL
//! (1 to 604800 seconds, refused once past), and the signature over the
//! method, the path as received, the query, the signed headers and the
//! payload hash.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDateTime, Utc};
use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::{Digest as _, Sha256};

/// A request as the fake received it, enough to check its signature.
pub(crate) struct Received<'a> {
    pub method: &'a str,
    /// The path exactly as received, still percent-encoded.
    pub raw_path: &'a str,
    /// Query parameters, decoded, in arrival order.
    pub query: &'a [(String, String)],
    /// Header values by lower-case name; repeated headers joined by `,`.
    pub headers: &'a BTreeMap<String, String>,
}

/// Who may sign.
pub(crate) struct Server<'a> {
    pub access_key_id: &'a str,
    pub secret_access_key: &'a str,
    pub region: &'a str,
}

/// Why a signature was refused: an S3 error code and a message that names
/// no secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
}

fn refuse(status: u16, code: &'static str, message: impl Into<String>) -> Refusal {
    Refusal {
        status,
        code,
        message: message.into(),
    }
}

fn denied(message: impl Into<String>) -> Refusal {
    refuse(403, "AccessDenied", message)
}

/// What a checked request was signed with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Checked {
    /// Signed in the query (a presigned URL) rather than the header.
    pub presigned: bool,
    /// The payload hash the signature covers.
    pub payload_hash: String,
    /// Lower-case names of the signed headers.
    pub signed_headers: Vec<String>,
}

const MAX_SKEW_SECS: i64 = 15 * 60;
const MAX_EXPIRES_SECS: i64 = 604_800;

/// Check a request's signature as of `now`.
pub(crate) fn check(server: &Server<'_>, req: &Received<'_>, now: DateTime<Utc>) -> Result<Checked, Refusal> {
    let presigned = req.query.iter().any(|(k, _)| k == "X-Amz-Signature");
    let q = |name: &str| req.query.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());

    let (credential, signed, signature, date, payload_hash) = if presigned {
        if q("X-Amz-Algorithm") != Some("AWS4-HMAC-SHA256") {
            return Err(denied("unsupported X-Amz-Algorithm"));
        }
        let (Some(credential), Some(signed), Some(signature), Some(date), Some(expires)) = (
            q("X-Amz-Credential"),
            q("X-Amz-SignedHeaders"),
            q("X-Amz-Signature"),
            q("X-Amz-Date"),
            q("X-Amz-Expires"),
        ) else {
            return Err(denied("a presigned URL lacks a signing parameter"));
        };
        let at = parse_date(date)?;
        let expires = parse_expires(expires)?;
        if (now - at).num_seconds() > expires {
            return Err(denied("Request has expired"));
        }
        if (at - now).num_seconds() > MAX_SKEW_SECS {
            return Err(refuse(
                403,
                "RequestTimeTooSkewed",
                "the request date is in the future",
            ));
        }
        let payload = q("X-Amz-Content-Sha256").unwrap_or("UNSIGNED-PAYLOAD");
        (credential, signed, signature, date, payload.to_owned())
    } else {
        let Some(auth) = req.headers.get("authorization") else {
            return Err(denied("no signature"));
        };
        let Some(fields) = auth.strip_prefix("AWS4-HMAC-SHA256 ") else {
            return Err(refuse(400, "InvalidArgument", "unsupported authorization type"));
        };
        let mut parts = BTreeMap::new();
        for field in fields.split(',') {
            if let Some((k, v)) = field.trim().split_once('=') {
                parts.insert(k, v);
            }
        }
        let (Some(credential), Some(signed), Some(signature)) = (
            parts.get("Credential").copied(),
            parts.get("SignedHeaders").copied(),
            parts.get("Signature").copied(),
        ) else {
            return Err(refuse(
                400,
                "AuthorizationHeaderMalformed",
                "the authorization header is incomplete",
            ));
        };
        let Some(date) = req.headers.get("x-amz-date") else {
            return Err(denied("no x-amz-date"));
        };
        let at = parse_date(date)?;
        if (now - at).num_seconds().abs() > MAX_SKEW_SECS {
            return Err(refuse(
                403,
                "RequestTimeTooSkewed",
                "the request time is too far from the server's",
            ));
        }
        let Some(payload) = req.headers.get("x-amz-content-sha256") else {
            return Err(refuse(400, "InvalidRequest", "missing x-amz-content-sha256"));
        };
        (credential, signed, signature, date.as_str(), payload.clone())
    };

    let scope: Vec<&str> = credential.split('/').collect();
    let [key_id, day, region, service, terminator] = scope[..] else {
        return Err(refuse(
            400,
            "AuthorizationQueryParametersError",
            "malformed credential",
        ));
    };
    if key_id != server.access_key_id {
        return Err(refuse(403, "InvalidAccessKeyId", "unknown access key id"));
    }
    if day != &date[..date.len().min(8)] {
        return Err(denied("credential scope date does not match the request date"));
    }
    if region != server.region {
        return Err(refuse(400, "AuthorizationHeaderMalformed", "wrong region"));
    }
    if service != "s3" || terminator != "aws4_request" {
        return Err(denied("wrong credential scope"));
    }

    let signed_headers: Vec<String> = signed.split(';').map(str::to_owned).collect();
    if !signed_headers.iter().any(|h| h == "host") {
        return Err(denied("host is not signed"));
    }
    if signed_headers.windows(2).any(|w| w[0] >= w[1]) {
        return Err(denied("signed headers are not sorted"));
    }
    // Every x-amz-* header sent must be signed, except the checksum
    // headers, which Supabase Storage ignores and so does this fake. S3
    // refuses unsigned x-amz-* headers on a presigned URL too.
    for name in req.headers.keys() {
        let checksum = name.starts_with("x-amz-checksum-") || name == "x-amz-sdk-checksum-algorithm";
        if name.starts_with("x-amz-") && !checksum && !signed_headers.contains(name) {
            return Err(denied(format!("{name} is sent but not signed")));
        }
    }
    let mut canonical_headers = String::new();
    for name in &signed_headers {
        let Some(value) = req.headers.get(name) else {
            return Err(denied(format!("signed header {name} is missing")));
        };
        let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
        canonical_headers.push_str(&format!("{name}:{value}\n"));
    }

    let mut pairs: Vec<(String, String)> = req
        .query
        .iter()
        .filter(|(k, _)| k != "X-Amz-Signature")
        .map(|(k, v)| (encode(k), encode(v)))
        .collect();
    pairs.sort();
    let canonical_query = pairs
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    let canonical = format!(
        "{}\n{}\n{canonical_query}\n{canonical_headers}\n{signed}\n{payload_hash}",
        req.method, req.raw_path
    );
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{date}\n{day}/{region}/s3/aws4_request\n{}",
        hex::encode(Sha256::digest(canonical.as_bytes()))
    );
    let mut key = hmac(format!("AWS4{}", server.secret_access_key).as_bytes(), day);
    for part in [region, "s3", "aws4_request"] {
        key = hmac(&key, part);
    }
    let expected = hex::encode(hmac(&key, &to_sign));
    if !same(expected.as_bytes(), signature.as_bytes()) {
        return Err(refuse(
            403,
            "SignatureDoesNotMatch",
            "The request signature we calculated does not match the signature you provided",
        ));
    }
    Ok(Checked {
        presigned,
        payload_hash,
        signed_headers,
    })
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    // HMAC takes a key of any length.
    let mut mac = Hmac::<Sha256>::new_from_slice(key).unwrap_or_else(|_| unreachable!());
    mac.update(data.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// Compare without stopping at the first difference.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn parse_date(s: &str) -> Result<DateTime<Utc>, Refusal> {
    NaiveDateTime::parse_from_str(s, "%Y%m%dT%H%M%SZ")
        .map(|d| d.and_utc())
        .map_err(|_| denied("unreadable request date"))
}

fn parse_expires(s: &str) -> Result<i64, Refusal> {
    let ok = !s.is_empty() && s.len() <= 6 && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit());
    match s.parse::<i64>() {
        Ok(n) if ok && n <= MAX_EXPIRES_SECS => Ok(n),
        _ => Err(refuse(
            400,
            "AuthorizationQueryParametersError",
            "invalid X-Amz-Expires",
        )),
    }
}

/// RFC 3986 encoding of a query name or value, as SigV4 wants it.
pub(crate) fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Undo percent-encoding. `None` when the result is not UTF-8.
pub(crate) fn decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| char::from(b).to_digit(16);
        match (bytes[i], bytes.get(i + 1).copied(), bytes.get(i + 2).copied()) {
            (b'%', Some(h), Some(l)) if hex(h).is_some() && hex(l).is_some() => {
                let value = hex(h).unwrap_or(0) * 16 + hex(l).unwrap_or(0);
                out.push(u8::try_from(value).unwrap_or(0));
                i += 3;
            }
            (b, _, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The presigned GET of the S3 reference ("Authenticating Requests:
    /// Using Query Parameters"), with AWS's documented example credentials.
    #[test]
    fn accepts_the_published_presigned_example_while_it_lives() {
        let server = Server {
            access_key_id: "AKIAIOSFODNN7EXAMPLE",
            secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            region: "us-east-1",
        };
        let query: Vec<(String, String)> = [
            ("X-Amz-Algorithm", "AWS4-HMAC-SHA256"),
            (
                "X-Amz-Credential",
                "AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request",
            ),
            ("X-Amz-Date", "20130524T000000Z"),
            ("X-Amz-Expires", "86400"),
            ("X-Amz-SignedHeaders", "host"),
            (
                "X-Amz-Signature",
                "aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404",
            ),
        ]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
        let headers = BTreeMap::from([("host".to_owned(), "examplebucket.s3.amazonaws.com".to_owned())]);
        let req = Received {
            method: "GET",
            raw_path: "/test.txt",
            query: &query,
            headers: &headers,
        };
        let at: DateTime<Utc> = "2013-05-24T01:00:00Z".parse().unwrap();
        let ok = check(&server, &req, at).unwrap();
        assert!(ok.presigned);
        let late: DateTime<Utc> = "2013-05-25T00:00:01Z".parse().unwrap();
        assert_eq!(
            check(&server, &req, late).unwrap_err().message,
            "Request has expired"
        );
        let other = Received { method: "PUT", ..req };
        assert_eq!(
            check(&server, &other, at).unwrap_err().code,
            "SignatureDoesNotMatch"
        );
    }

    #[test]
    fn decodes_and_encodes() {
        assert_eq!(decode("a%2Fb%20c").as_deref(), Some("a/b c"));
        assert_eq!(decode("100%").as_deref(), Some("100%"));
        assert_eq!(encode("a/b c"), "a%2Fb%20c");
        assert!(parse_expires("0").is_err());
        assert!(parse_expires("604801").is_err());
        assert_eq!(parse_expires("900").unwrap(), 900);
    }
}
