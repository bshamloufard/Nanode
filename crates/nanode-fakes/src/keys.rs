//! Signing keys the fakes make at run time: P-256 for Supabase Auth, RSA
//! for a GitHub App (and for Supabase's RS256 option). Nothing key-shaped is
//! ever read from or written to the repository.

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::{KeyPair as RsaKeyPair, KeySize, PublicKeyComponents};
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use jsonwebtoken::{DecodingKey, EncodingKey};
use serde_json::{Value, json};

/// base64url without padding, as JWKs and JWTs use it.
pub(crate) fn b64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// A random lowercase string of `len` characters (hex), for ids and opaque
/// tokens. Built from v4 UUIDs, so it comes from the system's random source.
pub(crate) fn random_hex(len: usize) -> String {
    let mut out = String::with_capacity(len + 32);
    while out.len() < len {
        out.push_str(&uuid::Uuid::new_v4().simple().to_string());
    }
    out.truncate(len);
    out
}

/// An ES256 key pair.
#[derive(Clone)]
pub(crate) struct EcKey {
    pub kid: String,
    pkcs8: Vec<u8>,
    x: String,
    y: String,
}

impl EcKey {
    /// A fresh P-256 key with a random `kid`.
    pub fn generate() -> Self {
        let pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).expect("P-256 key generation");
        let pkcs8 = pair.to_pkcs8v1().expect("P-256 key serialises").as_ref().to_vec();
        // Uncompressed point: 0x04 || x (32 bytes) || y (32 bytes).
        let point = pair.public_key().as_ref();
        Self {
            kid: uuid::Uuid::new_v4().to_string(),
            x: b64url(&point[1..33]),
            y: b64url(&point[33..65]),
            pkcs8,
        }
    }

    pub fn encoding_key(&self) -> EncodingKey {
        EncodingKey::from_ec_der(&self.pkcs8)
    }

    pub fn decoding_key(&self) -> DecodingKey {
        DecodingKey::from_ec_components(&self.x, &self.y).expect("own public key decodes")
    }

    /// The private key as Apple hands out a `.p8` file: PKCS#8 PEM,
    /// labelled [`PKCS8_LABEL`].
    pub fn private_pem(&self) -> String {
        pem(PKCS8_LABEL, &self.pkcs8)
    }

    /// The public key as Supabase publishes it.
    pub fn jwk(&self) -> Value {
        json!({
            "alg": "ES256",
            "crv": "P-256",
            "ext": true,
            "key_ops": ["verify"],
            "kid": self.kid,
            "kty": "EC",
            "use": "sig",
            "x": self.x,
            "y": self.y,
        })
    }
}

/// The PEM label of a PKCS#1 RSA private key. Kept apart from the dashes
/// so no key header appears literally in the source.
pub(crate) const PEM_LABEL: &str = "RSA PRIVATE KEY";
/// The PEM label of a PKCS#8 private key, kept apart the same way.
pub(crate) const PKCS8_LABEL: &str = "PRIVATE KEY";
const DASHES: &str = "-----";

/// `der` as PEM with `label`, 64 characters a line.
fn pem(label: &str, der: &[u8]) -> String {
    let body = STANDARD.encode(der);
    let mut pem = format!("{DASHES}BEGIN {label}{DASHES}\n");
    for line in body.as_bytes().chunks(64) {
        pem.push_str(std::str::from_utf8(line).unwrap_or_default());
        pem.push('\n');
    }
    pem.push_str(&format!("{DASHES}END {label}{DASHES}\n"));
    pem
}

/// An RSA-2048 key pair.
#[derive(Clone)]
pub(crate) struct RsaKey {
    pub kid: String,
    pkcs1: Vec<u8>,
    n: Vec<u8>,
    e: Vec<u8>,
}

impl RsaKey {
    /// A fresh RSA-2048 key with a random `kid`.
    pub fn generate() -> Self {
        let pair = RsaKeyPair::generate(KeySize::Rsa2048).expect("RSA key generation");
        let pkcs8 = pair.as_der().expect("RSA key serialises");
        let pkcs1 = pkcs8_inner_key(pkcs8.as_ref()).expect("PKCS#8 wraps an RSAPrivateKey");
        let public = PublicKeyComponents::<Vec<u8>>::from(pair.public_key());
        Self {
            kid: uuid::Uuid::new_v4().to_string(),
            pkcs1,
            n: public.n,
            e: public.e,
        }
    }

    pub fn encoding_key(&self) -> EncodingKey {
        EncodingKey::from_rsa_der(&self.pkcs1)
    }

    pub fn decoding_key(&self) -> DecodingKey {
        DecodingKey::from_rsa_raw_components(&self.n, &self.e)
    }

    /// The private key as GitHub hands it out: PKCS#1 PEM, labelled
    /// [`PEM_LABEL`].
    pub fn private_pem(&self) -> String {
        pem(PEM_LABEL, &self.pkcs1)
    }

    /// The public key as a JWK.
    pub fn jwk(&self) -> Value {
        json!({
            "alg": "RS256",
            "e": b64url(&self.e),
            "ext": true,
            "key_ops": ["verify"],
            "kid": self.kid,
            "kty": "RSA",
            "n": b64url(&self.n),
            "use": "sig",
        })
    }
}

/// The `RSAPrivateKey` inside a PKCS#8 `PrivateKeyInfo`:
/// `SEQUENCE { INTEGER version, SEQUENCE algorithm, OCTET STRING key, … }`.
fn pkcs8_inner_key(der: &[u8]) -> Option<Vec<u8>> {
    let (tag, outer, _) = der_item(der)?;
    if tag != 0x30 {
        return None;
    }
    let (tag, _, rest) = der_item(outer)?;
    if tag != 0x02 {
        return None;
    }
    let (tag, _, rest) = der_item(rest)?;
    if tag != 0x30 {
        return None;
    }
    let (tag, key, _) = der_item(rest)?;
    (tag == 0x04).then(|| key.to_vec())
}

/// One DER item: its tag, its contents, and what follows it.
fn der_item(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *input.first()?;
    let first = *input.get(1)?;
    let (len, header) = if first < 0x80 {
        (usize::from(first), 2)
    } else {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 {
            return None;
        }
        let mut len = 0usize;
        for i in 0..count {
            len = (len << 8) | usize::from(*input.get(2 + i)?);
        }
        (len, 2 + count)
    };
    let end = header.checked_add(len)?;
    Some((tag, input.get(header..end)?, input.get(end..)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{Algorithm, Header, Validation};

    #[test]
    fn rsa_pem_signs_and_verifies() {
        let key = RsaKey::generate();
        let pem = key.private_pem();
        assert!(pem.starts_with(&format!("{DASHES}BEGIN {PEM_LABEL}{DASHES}\n")));
        let enc = EncodingKey::from_rsa_pem(pem.as_bytes()).expect("PEM loads");
        let token =
            jsonwebtoken::encode(&Header::new(Algorithm::RS256), &json!({"iss": "1"}), &enc).expect("signs");
        let mut v = Validation::new(Algorithm::RS256);
        v.required_spec_claims.clear();
        v.validate_exp = false;
        jsonwebtoken::decode::<Value>(&token, &key.decoding_key(), &v).expect("verifies");
    }

    #[test]
    fn ec_jwk_verifies() {
        let key = EcKey::generate();
        let token = jsonwebtoken::encode(
            &Header::new(Algorithm::ES256),
            &json!({"a": 1}),
            &key.encoding_key(),
        )
        .expect("signs");
        let jwk: jsonwebtoken::jwk::Jwk = serde_json::from_value(key.jwk()).expect("jwk parses");
        let mut v = Validation::new(Algorithm::ES256);
        v.required_spec_claims.clear();
        v.validate_exp = false;
        jsonwebtoken::decode::<Value>(&token, &DecodingKey::from_jwk(&jwk).expect("key"), &v)
            .expect("verifies");
    }

    #[test]
    fn ec_pem_signs_and_verifies() {
        let key = EcKey::generate();
        let pem = key.private_pem();
        assert!(pem.starts_with(&format!("{DASHES}BEGIN {PKCS8_LABEL}{DASHES}\n")));
        let enc = EncodingKey::from_ec_pem(pem.as_bytes()).expect("PEM loads");
        let token =
            jsonwebtoken::encode(&Header::new(Algorithm::ES256), &json!({"iss": "1"}), &enc).expect("signs");
        let mut v = Validation::new(Algorithm::ES256);
        v.required_spec_claims.clear();
        v.validate_exp = false;
        jsonwebtoken::decode::<Value>(&token, &key.decoding_key(), &v).expect("verifies");
    }
}
