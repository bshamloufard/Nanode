//! The user's secrets (client-protocol.md, Secrets; daemon-protocol.md,
//! Secrets; decision 0019, rule 12): `GET`, `PUT` and `DELETE
//! /v1/secrets…`, the key ring that seals values for the database,
//! `secrets.list` for a daemon, and `secrets.changed` to the user's
//! connected daemons.
//!
//! A value is sealed with AES-256-GCM (aws-lc-rs) under the newest key of
//! the ring, with a nonce made at random for each write. The associated
//! data is the user's id and the secret's name, so a row copied to another
//! user or name does not open. The keys come from the environment, never
//! from the database. A value is in this process's memory only while it is
//! sealed or opened; it is never logged, never put in an error or an event,
//! and never stored in `daemon_requests`.

use std::collections::BTreeMap;
use std::sync::Arc;

use aws_lc_rs::aead::{AES_256_GCM, Aad, NONCE_LEN, Nonce, RandomizedNonceKey};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_PAD_INDIFFERENT as BASE64;
use nanode_proto::client::{MAX_SECRET_VALUE_BYTES, PutSecret, SecretInfo, SecretList, is_valid_secret_name};
use nanode_proto::daemon::{SecretValue, SecretsListResult};
use nanode_proto::{ErrorCode, Secret};
use uuid::Uuid;

use crate::api::{Body, P, User};
use crate::config::ConfigError;
use crate::core::Core;
use crate::error::{ApiError, ApiResult};
use crate::hub::DaemonCmd;
use crate::store::{PutSecretOutcome, SealedSecret, StoreResult};

/// The most secrets one user may have (client-protocol.md).
pub const MAX_SECRETS_PER_USER: i64 = 100;

/// The most bytes one user's values may hold together (client-protocol.md):
/// they travel in a process's environment, which the machine bounds.
pub const MAX_SECRET_BYTES_PER_USER: i64 = 256 * 1024;

/// The length of a key: AES-256.
pub const KEY_BYTES: usize = 32;

/// Put before the user id and the name in the associated data, so a
/// sealed value means nothing to any other use of the same key.
const AAD_PREFIX: &[u8] = b"nanode/user_secrets/v1\0";

/// Names the machine sets itself, and names that would change how the
/// agent's own programs run or where their traffic goes; no secret may
/// take one
/// (client-protocol.md, `PUT /v1/secrets/{name}`).
pub fn is_reserved_name(name: &str) -> bool {
    nanode_proto::client::is_reserved_secret_name(name)
}

/// Why a value could not be sealed or opened. Says nothing of the value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CipherError {
    /// The row names a key version the ring does not hold.
    #[error("no key of version {0}")]
    UnknownKey(i32),
    /// The tag did not verify (wrong key, user, name or nonce, or a
    /// changed row), or the plaintext is not text.
    #[error("the value does not open")]
    DoesNotOpen,
    /// The cipher refused to seal.
    #[error("sealing failed")]
    SealFailed,
}

/// The keys secrets are sealed with, by version. The highest version
/// seals; every version opens. `Debug` prints the versions only.
#[derive(Clone)]
pub struct KeyRing {
    keys: Arc<BTreeMap<i32, RandomizedNonceKey>>,
}

impl std::fmt::Debug for KeyRing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyRing")
            .field("versions", &self.versions())
            .finish()
    }
}

/// The associated data of a value sealed for one use: `prefix` names the
/// use (it ends in a NUL), then the user's id, then what the value is
/// within that use. A row copied to another user, name or use does not
/// open.
pub fn aad_for(prefix: &[u8], user_id: Uuid, name: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(prefix.len() + 16 + name.len());
    out.extend_from_slice(prefix);
    out.extend_from_slice(user_id.as_bytes());
    out.extend_from_slice(name);
    out
}

/// The associated data of a user's secret.
fn aad(user_id: Uuid, name: &str) -> Vec<u8> {
    aad_for(AAD_PREFIX, user_id, name.as_bytes())
}

/// One key from its base64 text. The error never holds the text.
fn decode_key(variable: &'static str, label: &str, text: &str) -> Result<[u8; KEY_BYTES], ConfigError> {
    let bytes = BASE64.decode(text.trim()).map_err(|_| ConfigError::Invalid {
        name: variable,
        why: format!("{label} is not base64"),
    })?;
    <[u8; KEY_BYTES]>::try_from(bytes.as_slice()).map_err(|_| ConfigError::Invalid {
        name: variable,
        why: format!(
            "{label} must be {KEY_BYTES} bytes, written in base64; it is {} bytes",
            bytes.len()
        ),
    })
}

impl KeyRing {
    /// A ring of `(version, key)`. Versions must be 1 or more and differ.
    pub fn new(keys: impl IntoIterator<Item = (i32, [u8; KEY_BYTES])>) -> Result<Self, String> {
        let mut ring = BTreeMap::new();
        for (version, key) in keys {
            if version < 1 {
                return Err(format!("key version {version} is below 1"));
            }
            let sealing = RandomizedNonceKey::new(&AES_256_GCM, &key)
                .map_err(|_| format!("key version {version} was refused by the cipher"))?;
            if ring.insert(version, sealing).is_some() {
                return Err(format!("key version {version} is given twice"));
            }
        }
        if ring.is_empty() {
            return Err("no key".to_owned());
        }
        Ok(Self { keys: Arc::new(ring) })
    }

    /// The ring the settings give: `SECRETS_ENCRYPTION_KEY` (one key in
    /// base64, version 1) or `SECRETS_ENCRYPTION_KEYS` (`version:key,…`),
    /// not both. `None` when neither is set. An error names the variable
    /// and what is wrong, never a key.
    pub fn from_settings(single: Option<String>, list: Option<String>) -> Result<Option<Self>, ConfigError> {
        const SINGLE: &str = "SECRETS_ENCRYPTION_KEY";
        const LIST: &str = "SECRETS_ENCRYPTION_KEYS";
        let keys = match (single, list) {
            (None, None) => return Ok(None),
            (Some(_), Some(_)) => {
                return Err(ConfigError::Invalid {
                    name: LIST,
                    why: format!("set {SINGLE} or {LIST}, not both"),
                });
            }
            (Some(text), None) => vec![(1, decode_key(SINGLE, "the key", &text)?)],
            (None, Some(text)) => {
                let mut keys = Vec::new();
                for (i, entry) in text.split(',').map(str::trim).enumerate() {
                    if entry.is_empty() {
                        continue;
                    }
                    let Some((version, key)) = entry.split_once(':') else {
                        return Err(ConfigError::Invalid {
                            name: LIST,
                            why: format!("entry {} is not version:key", i + 1),
                        });
                    };
                    let version = version
                        .trim()
                        .parse::<i32>()
                        .ok()
                        .filter(|v| *v >= 1)
                        .ok_or_else(|| ConfigError::Invalid {
                            name: LIST,
                            why: format!("entry {}: the version must be a whole number from 1", i + 1),
                        })?;
                    keys.push((
                        version,
                        decode_key(LIST, &format!("the key of version {version}"), key)?,
                    ));
                }
                keys
            }
        };
        Self::new(keys)
            .map(Some)
            .map_err(|why| ConfigError::Invalid { name: LIST, why })
    }

    /// The versions held, in order.
    pub fn versions(&self) -> Vec<i32> {
        self.keys.keys().copied().collect()
    }

    /// The version new values are sealed under.
    pub fn current_version(&self) -> i32 {
        self.keys.keys().next_back().copied().unwrap_or(1)
    }

    /// Seal `value` as `name` of `user_id`, under the current key, with a
    /// fresh random nonce.
    pub fn seal(&self, user_id: Uuid, name: &str, value: &str) -> Result<SealedSecret, CipherError> {
        self.seal_with(&aad(user_id, name), value)
    }

    /// Open a value stored as `name` of `user_id`.
    pub fn open(&self, user_id: Uuid, name: &str, sealed: &SealedSecret) -> Result<Secret, CipherError> {
        self.open_with(&aad(user_id, name), sealed)
    }

    /// Seal `value` with the associated data `aad` ([`aad_for`]), under
    /// the current key, with a fresh random nonce.
    pub fn seal_with(&self, aad: &[u8], value: &str) -> Result<SealedSecret, CipherError> {
        let (&key_version, key) = self.keys.iter().next_back().ok_or(CipherError::SealFailed)?;
        let mut in_out = value.as_bytes().to_vec();
        let nonce = key
            .seal_in_place_append_tag(Aad::from(aad), &mut in_out)
            .map_err(|_| CipherError::SealFailed)?;
        Ok(SealedSecret {
            ciphertext: in_out,
            nonce: nonce.as_ref().to_vec(),
            key_version,
        })
    }

    /// Open a value sealed with the associated data `aad`.
    pub fn open_with(&self, aad: &[u8], sealed: &SealedSecret) -> Result<Secret, CipherError> {
        let key = self
            .keys
            .get(&sealed.key_version)
            .ok_or(CipherError::UnknownKey(sealed.key_version))?;
        let nonce: [u8; NONCE_LEN] = sealed
            .nonce
            .as_slice()
            .try_into()
            .map_err(|_| CipherError::DoesNotOpen)?;
        let mut in_out = sealed.ciphertext.clone();
        let plain = key
            .open_in_place(Nonce::assume_unique_for_key(nonce), Aad::from(aad), &mut in_out)
            .map_err(|_| CipherError::DoesNotOpen)?;
        let len = plain.len();
        in_out.truncate(len);
        String::from_utf8(in_out)
            .map(Secret::new)
            .map_err(|_| CipherError::DoesNotOpen)
    }
}

/// Log, once at start, that secrets are off when no key is configured.
pub fn warn_if_unconfigured(config: &crate::config::Config) {
    if config.secrets_keys.is_none() {
        tracing::warn!(
            "SECRETS_ENCRYPTION_KEY is not set: the secrets routes answer unavailable and daemons get no secrets"
        );
    }
}

/// The secrets routes.
pub fn routes() -> Router<Core> {
    Router::new()
        .route("/v1/secrets", get(list))
        .route("/v1/secrets/{name}", put(put_secret).delete(delete_secret))
}

/// The ring, or 503 `unavailable` when the service has none.
fn ring(core: &Core) -> ApiResult<&KeyRing> {
    core.config.secrets_keys.as_ref().ok_or_else(|| {
        ApiError::new(
            ErrorCode::Unavailable,
            "Secrets are not configured on this service.",
        )
    })
}

/// A name a secret may have: the pattern, and not one the machine sets.
fn check_name(name: &str) -> ApiResult<()> {
    if !is_valid_secret_name(name) {
        return Err(ApiError::invalid(
            "A secret's name matches [A-Z_][A-Z0-9_]{0,63}.",
        ));
    }
    if is_reserved_name(name) {
        return Err(ApiError::invalid(
            "This name is reserved: the machine sets it itself, or it would change how the agent's programs run (PATH, HOME, the shell's prompt and start-up names, the proxy and certificate names, NODE_OPTIONS, git's command and configuration names, NANODE_*, PI_*, LD_*).",
        ));
    }
    Ok(())
}

/// A value a secret may have: 1 byte to 64 KiB, no NUL byte.
fn check_value(value: &str) -> ApiResult<()> {
    if value.len() > MAX_SECRET_VALUE_BYTES {
        return Err(ApiError::new(
            ErrorCode::PayloadTooLarge,
            "A secret's value is at most 64 KiB.",
        ));
    }
    if value.is_empty() {
        return Err(ApiError::invalid("A secret's value is at least 1 byte."));
    }
    if value.as_bytes().contains(&0) {
        return Err(ApiError::invalid("A secret's value may not hold a NUL byte."));
    }
    Ok(())
}

/// `GET /v1/secrets`: names and times, never values.
async fn list(State(core): State<Core>, User(user): User) -> ApiResult<Json<SecretList>> {
    ring(&core)?;
    let secrets = core
        .store
        .secret_names(user)
        .await?
        .into_iter()
        .map(|(name, updated_at)| SecretInfo { name, updated_at })
        .collect();
    Ok(Json(SecretList { secrets }))
}

/// `PUT /v1/secrets/{name}`.
async fn put_secret(
    State(core): State<Core>,
    User(user): User,
    P(name): P<String>,
    Body(body): Body<PutSecret>,
) -> ApiResult<StatusCode> {
    let ring = ring(&core)?;
    check_name(&name)?;
    check_value(body.value.expose())?;
    let sealed = ring.seal(user, &name, body.value.expose()).map_err(|e| {
        tracing::error!(error = %e, "sealing a secret failed");
        ApiError::internal()
    })?;
    // The value held is compared with the new one so that writing the same
    // value again tells no daemon (a value that no key opens differs).
    let same = |held: &SealedSecret| {
        ring.open(user, &name, held)
            .is_ok_and(|v| v.expose() == body.value.expose())
    };
    let outcome = core
        .store
        .put_secret(
            user,
            &name,
            &sealed,
            MAX_SECRETS_PER_USER,
            MAX_SECRET_BYTES_PER_USER,
            same,
        )
        .await?;
    drop(body);
    match outcome {
        PutSecretOutcome::Stored { changed: true } => {}
        PutSecretOutcome::Stored { changed: false } => return Ok(StatusCode::NO_CONTENT),
        PutSecretOutcome::TooMany => {
            return Err(ApiError::invalid(format!(
                "A user has at most {MAX_SECRETS_PER_USER} secrets."
            )));
        }
        PutSecretOutcome::TooLarge => {
            return Err(ApiError::invalid(
                "A user's secret values together hold at most 256 KiB.",
            ));
        }
    }
    tell_daemons(&core, user).await;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /v1/secrets/{name}`: 204 whether or not it existed.
async fn delete_secret(
    State(core): State<Core>,
    User(user): User,
    P(name): P<String>,
) -> ApiResult<StatusCode> {
    ring(&core)?;
    if core.store.delete_secret(user, &name).await? {
        tell_daemons(&core, user).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Send `secrets.changed` to every connected daemon of the user's threads.
/// A failure is logged: the write it follows has been made.
async fn tell_daemons(core: &Core, user: Uuid) {
    match core.store.running_threads_of(user).await {
        Ok(threads) => {
            for thread_id in threads {
                core.hub.to_daemon(thread_id, DaemonCmd::SecretsChanged);
            }
        }
        Err(e) => tracing::warn!(error = %e, "telling daemons that secrets changed failed"),
    }
}

/// Count the stored secrets that no key of the ring opens, and warn when
/// there are any: their users' daemons get them no more until the users
/// set them again (a key version dropped from `SECRETS_ENCRYPTION_KEYS`, or
/// replaced by another key). Run once at start, in the background; reads
/// the rows a page at a time.
pub async fn count_unopenable(core: Core) {
    const PAGE: i64 = 500;
    let Some(ring) = core.config.secrets_keys.as_ref() else {
        return;
    };
    let (mut unopenable, mut after) = (0u64, None);
    loop {
        let page = match core.store.sealed_secrets_page(after.as_ref(), PAGE).await {
            Ok(page) => page,
            Err(e) => {
                tracing::warn!(error = %e, "secrets: counting the stored secrets that do not open failed");
                return;
            }
        };
        let full = i64::try_from(page.len()).unwrap_or(i64::MAX) >= PAGE;
        for (user, row) in &page {
            if ring.open(*user, &row.name, &row.sealed).is_err() {
                unopenable += 1;
            }
        }
        if !full {
            break;
        }
        after = page.last().map(|(user, row)| (*user, row.name.clone()));
    }
    if unopenable > 0 {
        tracing::warn!(
            unopenable,
            "secrets: {unopenable} stored secrets open with no key in the ring; daemons do not \
             get them until their users set them again (keep old key versions in \
             SECRETS_ENCRYPTION_KEYS until then)"
        );
    }
}

/// `secrets.list` for a daemon of a thread of `user_id`: every secret that
/// opens, by name. With no key configured, none. A row that does not open
/// is left out and logged by name. Answered afresh each time: the result
/// is never stored under the request's key.
pub async fn for_daemon(core: &Core, user_id: Uuid) -> StoreResult<SecretsListResult> {
    let Some(ring) = core.config.secrets_keys.as_ref() else {
        return Ok(SecretsListResult { secrets: Vec::new() });
    };
    // None for a machine of an account being deleted (its rows are gone
    // too; this holds for one written since).
    if core.store.account_deleting(user_id).await? {
        return Ok(SecretsListResult { secrets: Vec::new() });
    }
    let mut secrets = Vec::new();
    for row in core.store.sealed_secrets(user_id).await? {
        if is_reserved_name(&row.name) {
            continue;
        }
        match ring.open(user_id, &row.name, &row.sealed) {
            Ok(value) => secrets.push(SecretValue {
                name: row.name,
                value,
            }),
            Err(e) => {
                tracing::warn!(%user_id, name = %row.name, key_version = row.sealed.key_version, error = %e, "a stored secret does not open; left out");
            }
        }
    }
    Ok(SecretsListResult { secrets })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(byte: u8) -> [u8; KEY_BYTES] {
        // Made at run time from a byte; never a real key.
        [byte; KEY_BYTES]
    }

    fn b64(bytes: &[u8]) -> String {
        BASE64.encode(bytes)
    }

    #[test]
    fn a_value_opens_only_as_its_user_and_name() {
        let ring = KeyRing::new([(1, key(7))]).unwrap();
        let (alice, bob) = (Uuid::new_v4(), Uuid::new_v4());
        let sealed = ring.seal(alice, "NPM_TOKEN", "value-1").unwrap();
        assert_eq!(sealed.key_version, 1);
        assert_eq!(sealed.nonce.len(), NONCE_LEN);
        assert_ne!(sealed.ciphertext, b"value-1");
        assert_eq!(
            ring.open(alice, "NPM_TOKEN", &sealed).unwrap().expose(),
            "value-1"
        );
        assert_eq!(
            ring.open(bob, "NPM_TOKEN", &sealed),
            Err(CipherError::DoesNotOpen)
        );
        assert_eq!(ring.open(alice, "OTHER", &sealed), Err(CipherError::DoesNotOpen));
        let mut changed = sealed.clone();
        changed.ciphertext[0] ^= 1;
        assert_eq!(
            ring.open(alice, "NPM_TOKEN", &changed),
            Err(CipherError::DoesNotOpen)
        );
    }

    #[test]
    fn each_write_has_its_own_nonce() {
        let ring = KeyRing::new([(1, key(7))]).unwrap();
        let user = Uuid::new_v4();
        let a = ring.seal(user, "A", "same").unwrap();
        let b = ring.seal(user, "A", "same").unwrap();
        assert_ne!(a.nonce, b.nonce);
        assert_ne!(a.ciphertext, b.ciphertext);
    }

    #[test]
    fn the_newest_key_seals_and_every_key_opens() {
        let user = Uuid::new_v4();
        let old = KeyRing::new([(1, key(1))]).unwrap();
        let v1 = old.seal(user, "A", "one").unwrap();
        let both = KeyRing::new([(2, key(2)), (1, key(1))]).unwrap();
        assert_eq!(both.current_version(), 2);
        let v2 = both.seal(user, "B", "two").unwrap();
        assert_eq!(v2.key_version, 2);
        assert_eq!(both.open(user, "A", &v1).unwrap().expose(), "one");
        assert_eq!(both.open(user, "B", &v2).unwrap().expose(), "two");
        // A ring without the version cannot open the row.
        assert_eq!(old.open(user, "B", &v2), Err(CipherError::UnknownKey(2)));
        // The same version under another key fails closed.
        let wrong = KeyRing::new([(1, key(9))]).unwrap();
        assert_eq!(wrong.open(user, "A", &v1), Err(CipherError::DoesNotOpen));
    }

    #[test]
    fn settings_name_the_variable_and_never_the_key() {
        let good = b64(&key(3));
        let ring = KeyRing::from_settings(Some(good.clone()), None).unwrap().unwrap();
        assert_eq!(ring.versions(), [1]);
        assert!(KeyRing::from_settings(None, None).unwrap().is_none());
        let list = format!("1:{},3:{}", good, b64(&key(4)));
        let ring = KeyRing::from_settings(None, Some(list)).unwrap().unwrap();
        assert_eq!(ring.versions(), [1, 3]);
        assert_eq!(ring.current_version(), 3);
        assert!(!format!("{ring:?}").contains(&good));

        let short = b64(&[5u8; 16]);
        let not_b64 = "not base64 at all!".to_owned();
        let cases: Vec<(Option<String>, Option<String>, &str)> = vec![
            (Some(short.clone()), None, "SECRETS_ENCRYPTION_KEY"),
            (Some(not_b64.clone()), None, "SECRETS_ENCRYPTION_KEY"),
            (
                Some(good.clone()),
                Some(format!("1:{good}")),
                "SECRETS_ENCRYPTION_KEYS",
            ),
            (None, Some(good.clone()), "SECRETS_ENCRYPTION_KEYS"),
            (None, Some(format!("0:{good}")), "SECRETS_ENCRYPTION_KEYS"),
            (None, Some(format!("x:{good}")), "SECRETS_ENCRYPTION_KEYS"),
            (
                None,
                Some(format!("1:{good},1:{good}")),
                "SECRETS_ENCRYPTION_KEYS",
            ),
            (None, Some(format!("1:{short}")), "SECRETS_ENCRYPTION_KEYS"),
            (None, Some(format!("1:{not_b64}")), "SECRETS_ENCRYPTION_KEYS"),
            (None, Some(" , ".to_owned()), "SECRETS_ENCRYPTION_KEYS"),
        ];
        for (single, list, variable) in cases {
            let err = KeyRing::from_settings(single, list).unwrap_err();
            let ConfigError::Invalid { name, why } = &err else {
                panic!("{err}");
            };
            assert_eq!(*name, variable, "{err}");
            let shown = err.to_string();
            for secret in [&good, &short, &not_b64] {
                assert!(!shown.contains(secret.as_str()), "{shown}");
            }
            assert!(!why.is_empty());
        }
    }

    #[test]
    fn reserved_names() {
        for name in [
            "PATH",
            "HOME",
            "USER",
            "SHELL",
            "TERM",
            "NANODE_X",
            "PI_HOME",
            "LD_PRELOAD",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "NO_PROXY",
            "NODE_OPTIONS",
            "NODE_EXTRA_CA_CERTS",
        ] {
            assert!(is_reserved_name(name), "{name}");
        }
        for name in ["NPM_TOKEN", "PATHS", "TERMINAL", "PI", "LD"] {
            assert!(!is_reserved_name(name), "{name}");
        }
    }
}
