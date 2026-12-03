//! The APNs sender: token-based authentication over HTTP/2
//! (`docs/research/platform.md`, section 6).
//!
//! [`ApnsSender::committed`] only decides which events push, notes which of
//! the user's devices have that thread on screen, and queues a job. A task
//! of its own (started on the first job, stopped by `core.shutdown`) reads
//! the user's `notify` flags and devices and sends one request per device,
//! a few at a time. The queue is bounded: when full, the oldest job is
//! dropped and counted in the log.
//!
//! Answers: 200 is done; 410, or 400 `BadDeviceToken` or `Unregistered`,
//! removes the token from its device; 403 `ExpiredProviderToken` renews the
//! provider token and tries once more; 429, 5xx and network failures are
//! retried with a doubling backoff, then dropped; anything else is logged
//! and dropped. A failed push never touches the thread.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use nanode_proto::Secret;
use nanode_proto::client::Notify;
use nanode_proto::events::Event;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use url::Url;
use uuid::Uuid;

use super::{PushKind, Pusher, kind_of, payload};
use crate::config::ApnsConfig;
use crate::core::Core;
use crate::store::PushDevice;

/// A provider token is reused this long. Apple refuses one older than 60
/// minutes and one renewed within 20.
pub const TOKEN_REUSE: Duration = Duration::from_secs(50 * 60);

/// How long a push is kept by Apple for a device that is offline.
const STORE_FOR: Duration = Duration::from_secs(24 * 60 * 60);

/// What the sender needs. [`ApnsSettings::from_config`] gives the
/// production values; tests shorten the timings.
#[derive(Debug, Clone)]
pub struct ApnsSettings {
    /// `APNS_TEAM_ID`: the provider token's `iss`.
    pub team_id: String,
    /// `APNS_KEY_ID`: the provider token's `kid`.
    pub key_id: String,
    /// `APNS_PRIVATE_KEY`: the `.p8` key, PKCS#8 PEM.
    pub private_key: Secret,
    /// Production devices are pushed to here.
    pub base_url: Url,
    /// Development (`sandbox`) devices are pushed to here.
    pub sandbox_base_url: Url,
    /// Jobs held at most; beyond this the oldest is dropped.
    pub queue_capacity: usize,
    /// Jobs sent at once.
    pub concurrency: usize,
    /// One request's limit, answer included.
    pub request_timeout: Duration,
    /// Retries after a 429, a 5xx or a network failure.
    pub retries: u32,
    /// The first wait before a retry; doubles each time.
    pub retry_backoff: Duration,
}

impl ApnsSettings {
    /// The production values for `config`.
    pub fn from_config(config: &ApnsConfig) -> Self {
        Self {
            team_id: config.team_id.clone(),
            key_id: config.key_id.clone(),
            private_key: config.private_key.clone(),
            base_url: config.base_url.clone(),
            sandbox_base_url: config.sandbox_base_url.clone(),
            queue_capacity: 1024,
            concurrency: 8,
            request_timeout: Duration::from_secs(10),
            retries: 3,
            retry_backoff: Duration::from_secs(1),
        }
    }
}

/// Why the sender could not be built.
#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    /// `APNS_PRIVATE_KEY` is not a P-256 key in PKCS#8 PEM.
    #[error("APNS_PRIVATE_KEY is not a P-256 PKCS#8 PEM key")]
    Key,
    /// A provider token could not be signed with it.
    #[error("APNS_PRIVATE_KEY cannot sign a provider token")]
    Sign,
    /// The HTTP client.
    #[error("APNs HTTP client: {0}")]
    Http(#[from] reqwest::Error),
}

/// One push to make: about `seq` of `thread_id`, to the user's devices but
/// those in `skip`.
#[derive(Debug, Clone)]
struct Job {
    user_id: Uuid,
    thread_id: Uuid,
    seq: i64,
    kind: PushKind,
    /// Devices in the foreground on the thread when the event committed.
    skip: Vec<Uuid>,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    dropped: u64,
}

struct ProviderToken {
    jwt: Arc<str>,
    made: Instant,
}

/// What an answer means for the sender.
#[derive(Debug)]
enum Outcome {
    Delivered,
    /// The token is dead; with the moment APNs says it went bad.
    Unregistered(Option<DateTime<Utc>>),
    ExpiredProviderToken,
    /// Worth another try: 429, 5xx, or no answer.
    Retry(String),
    /// Nothing to do but log it.
    Refused(u16, String),
}

struct Inner {
    settings: ApnsSettings,
    key: EncodingKey,
    production: reqwest::Client,
    sandbox: reqwest::Client,
    queue: Mutex<Queue>,
    wake: tokio::sync::Notify,
    started: AtomicBool,
    token: Mutex<Option<ProviderToken>>,
}

/// The APNs [`Pusher`].
pub struct ApnsSender {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for ApnsSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApnsSender").finish_non_exhaustive()
    }
}

fn client(base: &Url, timeout: Duration) -> reqwest::Result<reqwest::Client> {
    let mut b = crate::model_proxy::upstream_http_client_builder()
        .http2_prior_knowledge()
        .timeout(timeout);
    if base.scheme() == "http" {
        // Only a local fake is served without TLS.
        b = b.no_proxy();
    }
    b.build()
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl ApnsSender {
    /// A sender for `settings`. Checks the key by signing a token.
    pub fn new(settings: ApnsSettings) -> Result<Self, SetupError> {
        let key = EncodingKey::from_ec_pem(settings.private_key.expose().as_bytes())
            .map_err(|_| SetupError::Key)?;
        let production = client(&settings.base_url, settings.request_timeout)?;
        let sandbox = client(&settings.sandbox_base_url, settings.request_timeout)?;
        let inner = Inner {
            settings,
            key,
            production,
            sandbox,
            queue: Mutex::new(Queue::default()),
            wake: tokio::sync::Notify::new(),
            started: AtomicBool::new(false),
            token: Mutex::new(None),
        };
        inner.sign().map_err(|_| SetupError::Sign)?;
        Ok(Self {
            inner: Arc::new(inner),
        })
    }
}

impl Pusher for ApnsSender {
    fn committed(&self, core: &Core, user_id: Uuid, events: &[Event]) {
        let mut skip: Option<Vec<Uuid>> = None;
        let mut queued = false;
        for event in events {
            let Some(kind) = kind_of(event) else { continue };
            let skip = skip
                .get_or_insert_with(|| core.hub.devices_on_screen(user_id, event.thread_id))
                .clone();
            self.inner.push(Job {
                user_id,
                thread_id: event.thread_id,
                seq: event.seq,
                kind,
                skip,
            });
            queued = true;
        }
        if !queued {
            return;
        }
        if !self.inner.started.swap(true, Ordering::SeqCst) {
            match tokio::runtime::Handle::try_current() {
                Ok(rt) => {
                    rt.spawn(run(self.inner.clone(), core.clone()));
                }
                Err(_) => self.inner.started.store(false, Ordering::SeqCst),
            }
        }
        self.inner.wake.notify_one();
    }
}

/// The sender's task: take jobs and send them, a few at a time, until
/// shutdown, which also abandons every send in progress.
async fn run(inner: Arc<Inner>, core: Core) {
    let limit = Arc::new(Semaphore::new(inner.settings.concurrency.max(1)));
    let mut sending = JoinSet::new();
    loop {
        let job = tokio::select! {
            biased;
            () = core.shutdown.cancelled() => break,
            job = inner.next() => job,
        };
        let permit = tokio::select! {
            biased;
            () = core.shutdown.cancelled() => break,
            permit = limit.clone().acquire_owned() => match permit {
                Ok(p) => p,
                Err(_) => break,
            },
        };
        while sending.try_join_next().is_some() {}
        let (inner, core) = (inner.clone(), core.clone());
        sending.spawn(async move {
            let _permit = permit;
            inner.deliver(&core, job).await;
        });
    }
    sending.shutdown().await;
    tracing::debug!("push sender stopped");
}

impl Inner {
    fn push(&self, job: Job) {
        let mut q = lock(&self.queue);
        q.jobs.push_back(job);
        if q.jobs.len() > self.settings.queue_capacity.max(1) {
            q.jobs.pop_front();
            q.dropped += 1;
            tracing::warn!(
                dropped_total = q.dropped,
                "push queue full; dropped the oldest push"
            );
        }
    }

    async fn next(&self) -> Job {
        loop {
            if let Some(job) = lock(&self.queue).jobs.pop_front() {
                return job;
            }
            self.wake.notified().await;
        }
    }

    /// A fresh provider token.
    fn sign(&self) -> jsonwebtoken::errors::Result<String> {
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.settings.key_id.clone());
        let claims = serde_json::json!({ "iss": self.settings.team_id, "iat": Utc::now().timestamp() });
        jsonwebtoken::encode(&header, &claims, &self.key)
    }

    /// The provider token to send: the cached one while it is younger than
    /// [`TOKEN_REUSE`], else a new one.
    fn provider_token(&self) -> Option<Arc<str>> {
        let mut cached = lock(&self.token);
        if let Some(t) = cached.as_ref()
            && t.made.elapsed() < TOKEN_REUSE
        {
            return Some(t.jwt.clone());
        }
        match self.sign() {
            Ok(jwt) => {
                let jwt: Arc<str> = jwt.into();
                *cached = Some(ProviderToken {
                    jwt: jwt.clone(),
                    made: Instant::now(),
                });
                Some(jwt)
            }
            Err(e) => {
                tracing::error!(error = %e, "could not sign an APNs provider token");
                None
            }
        }
    }

    /// Forget `rejected` if it is still the cached token, so the next
    /// request signs a new one. Several sends that meet the same expiry
    /// renew it once.
    fn renew(&self, rejected: &Arc<str>) {
        let mut cached = lock(&self.token);
        if cached.as_ref().is_some_and(|t| Arc::ptr_eq(&t.jwt, rejected)) {
            *cached = None;
        }
    }

    async fn deliver(&self, core: &Core, job: Job) {
        let notify = match core.store.settings(job.user_id).await {
            Ok(Some(s)) => serde_json::from_value::<Notify>(s.notify).unwrap_or_default(),
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(error = %e, thread_id = %job.thread_id, "push dropped: settings unreadable");
                return;
            }
        };
        if !job.kind.wanted(&notify) {
            return;
        }
        let devices = match core.store.push_devices(job.user_id).await {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!(error = %e, thread_id = %job.thread_id, "push dropped: devices unreadable");
                return;
            }
        };
        let body = payload(job.thread_id, job.seq, job.kind).to_string();
        let sends = devices
            .iter()
            .filter(|d| !job.skip.contains(&d.device_id))
            .map(|d| self.send(core, &job, d, &body));
        futures_util::future::join_all(sends).await;
    }

    /// One device: send, then act on the answer.
    async fn send(&self, core: &Core, job: &Job, device: &PushDevice, body: &str) {
        let mut renewed = false;
        let mut retries = 0;
        loop {
            let Some(jwt) = self.provider_token() else { return };
            let outcome = self.post(job, device, &jwt, body).await;
            match outcome {
                Outcome::Delivered => {
                    tracing::debug!(thread_id = %job.thread_id, device_id = %device.device_id,
                        kind = job.kind.as_str(), "push sent");
                    return;
                }
                Outcome::Unregistered(since) => {
                    tracing::info!(device_id = %device.device_id, "APNs says the device token is dead; removing it");
                    if let Err(e) = core
                        .store
                        .drop_device_token(job.user_id, device.device_id, device.apns_token.expose(), since)
                        .await
                    {
                        tracing::warn!(error = %e, device_id = %device.device_id, "could not remove a dead device token");
                    }
                    return;
                }
                Outcome::ExpiredProviderToken if !renewed => {
                    tracing::info!("APNs provider token expired; renewing it");
                    self.renew(&jwt);
                    renewed = true;
                }
                Outcome::Retry(why) if retries < self.settings.retries => {
                    let wait = self.settings.retry_backoff * 2u32.saturating_pow(retries);
                    retries += 1;
                    tracing::debug!(%why, device_id = %device.device_id, retry = retries, "push will be retried");
                    tokio::time::sleep(wait).await;
                }
                Outcome::Retry(why) => {
                    tracing::warn!(%why, thread_id = %job.thread_id, device_id = %device.device_id,
                        "push dropped after retries");
                    return;
                }
                Outcome::ExpiredProviderToken => {
                    tracing::warn!(device_id = %device.device_id, "push dropped: a renewed provider token was refused too");
                    return;
                }
                Outcome::Refused(status, reason) => {
                    tracing::warn!(status, %reason, thread_id = %job.thread_id,
                        device_id = %device.device_id, "push refused");
                    return;
                }
            }
        }
    }

    async fn post(&self, job: &Job, device: &PushDevice, jwt: &str, body: &str) -> Outcome {
        let (base, http) = if device.environment == "sandbox" {
            (&self.settings.sandbox_base_url, &self.sandbox)
        } else {
            (&self.settings.base_url, &self.production)
        };
        let url = format!(
            "{}/3/device/{}",
            base.as_str().trim_end_matches('/'),
            device.apns_token.expose()
        );
        let expiration = Utc::now().timestamp() + i64::try_from(STORE_FOR.as_secs()).unwrap_or(0);
        let sent = http
            .post(url)
            .header("authorization", format!("bearer {jwt}"))
            .header("apns-topic", &device.bundle_id)
            .header("apns-push-type", "alert")
            .header("apns-priority", "10")
            .header("apns-expiration", expiration.to_string())
            .header(
                "apns-collapse-id",
                format!("{}:{}", job.thread_id, job.kind.as_str()),
            )
            .header("apns-id", Uuid::new_v4().to_string())
            .header("content-type", "application/json")
            .body(body.to_owned())
            .send()
            .await;
        let response = match sent {
            Ok(r) => r,
            // The error names the URL, which holds the device token.
            Err(e) => return Outcome::Retry(describe(&e)),
        };
        let status = response.status().as_u16();
        if status == 200 {
            return Outcome::Delivered;
        }
        let answer: serde_json::Value = response.json().await.unwrap_or_default();
        let reason = answer
            .get("reason")
            .and_then(|r| r.as_str())
            .unwrap_or_default()
            .to_owned();
        outcome(
            status,
            &reason,
            answer.get("timestamp").and_then(serde_json::Value::as_i64),
        )
    }
}

/// A network failure, without its URL.
fn describe(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "timed out".to_owned()
    } else if e.is_connect() {
        "could not connect".to_owned()
    } else {
        "request failed".to_owned()
    }
}

fn outcome(status: u16, reason: &str, timestamp_ms: Option<i64>) -> Outcome {
    match (status, reason) {
        (200, _) => Outcome::Delivered,
        (410, _) => Outcome::Unregistered(timestamp_ms.and_then(DateTime::from_timestamp_millis)),
        (400, "BadDeviceToken" | "Unregistered") => Outcome::Unregistered(None),
        (403, "ExpiredProviderToken") => Outcome::ExpiredProviderToken,
        (429 | 500..=599, _) => Outcome::Retry(format!("{status} {reason}")),
        _ => Outcome::Refused(status, reason.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    /// A sender with a key made here, pointed nowhere.
    fn sender() -> ApnsSender {
        use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
        let pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
        let der = pair.to_pkcs8v1().unwrap();
        let dashes = "-----";
        let label = "PRIVATE KEY";
        let pem = format!(
            "{dashes}BEGIN {label}{dashes}\n{}\n{dashes}END {label}{dashes}\n",
            base64::engine::general_purpose::STANDARD.encode(der.as_ref())
        );
        let url: Url = "http://127.0.0.1:9".parse().unwrap();
        ApnsSender::new(ApnsSettings {
            team_id: "TEAM000001".to_owned(),
            key_id: "KEY0000001".to_owned(),
            private_key: Secret::new(pem),
            base_url: url.clone(),
            sandbox_base_url: url,
            queue_capacity: 2,
            concurrency: 1,
            request_timeout: Duration::from_secs(1),
            retries: 0,
            retry_backoff: Duration::from_millis(1),
        })
        .unwrap()
    }

    #[test]
    fn a_key_that_is_not_pem_is_refused() {
        let s = sender();
        let mut settings = s.inner.settings.clone();
        settings.private_key = Secret::new("not a key".to_owned());
        assert!(matches!(ApnsSender::new(settings), Err(SetupError::Key)));
    }

    #[test]
    fn the_provider_token_is_reused_then_renewed() {
        let s = sender();
        let first = s.inner.provider_token().unwrap();
        assert!(Arc::ptr_eq(&first, &s.inner.provider_token().unwrap()));

        // Renewing a token that is no longer cached changes nothing.
        s.inner.renew(&Arc::from("old"));
        assert!(Arc::ptr_eq(&first, &s.inner.provider_token().unwrap()));
        s.inner.renew(&first);
        let second = s.inner.provider_token().unwrap();
        assert!(!Arc::ptr_eq(&first, &second));

        // Past its reuse age a token is replaced.
        if let Some(old) = Instant::now().checked_sub(TOKEN_REUSE) {
            lock(&s.inner.token).as_mut().unwrap().made = old;
            assert!(!Arc::ptr_eq(&second, &s.inner.provider_token().unwrap()));
        }
    }

    #[test]
    fn a_full_queue_drops_the_oldest() {
        let s = sender();
        for seq in 1..=3 {
            s.inner.push(Job {
                user_id: Uuid::nil(),
                thread_id: Uuid::nil(),
                seq,
                kind: PushKind::TurnDone,
                skip: Vec::new(),
            });
        }
        let q = lock(&s.inner.queue);
        assert_eq!(q.dropped, 1);
        let seqs: Vec<i64> = q.jobs.iter().map(|j| j.seq).collect();
        assert_eq!(seqs, [2, 3]);
    }

    #[test]
    fn answers_map_to_what_the_sender_does() {
        assert!(matches!(outcome(200, "", None), Outcome::Delivered));
        assert!(matches!(
            outcome(410, "Unregistered", Some(1_800_000_000_000)),
            Outcome::Unregistered(Some(_))
        ));
        assert!(matches!(
            outcome(410, "ExpiredToken", None),
            Outcome::Unregistered(None)
        ));
        assert!(matches!(
            outcome(400, "BadDeviceToken", None),
            Outcome::Unregistered(None)
        ));
        assert!(matches!(
            outcome(400, "Unregistered", None),
            Outcome::Unregistered(None)
        ));
        assert!(matches!(
            outcome(403, "ExpiredProviderToken", None),
            Outcome::ExpiredProviderToken
        ));
        assert!(matches!(outcome(429, "TooManyRequests", None), Outcome::Retry(_)));
        assert!(matches!(outcome(503, "Shutdown", None), Outcome::Retry(_)));
        assert!(matches!(outcome(500, "", None), Outcome::Retry(_)));
        assert!(matches!(
            outcome(400, "MissingTopic", None),
            Outcome::Refused(400, _)
        ));
        assert!(matches!(
            outcome(403, "InvalidProviderToken", None),
            Outcome::Refused(403, _)
        ));
        assert!(matches!(
            outcome(413, "PayloadTooLarge", None),
            Outcome::Refused(413, _)
        ));
    }
}
