//! The APNs sender: token-based authentication over HTTP/2
//! (`docs/research/platform.md`, section 6).
//!
//! [`ApnsSender::committed`] only decides which events push, notes which of
//! the user's devices have that thread on screen, and queues a job. A task
//! of its own (started on the first job, stopped by `core.shutdown`) takes
//! jobs from the per-user queues ([`super::queue`]: one job per user in
//! flight, users in turn, a rate per user), reads the user's `notify` flags
//! and devices, and sends one request per device, a few devices at a time.
//! At most `concurrency` jobs send at once. A job waiting to retry gives its
//! send slot back for the wait (its user stays in flight, which keeps that
//! user's pushes in order).
//!
//! Answers: 200 is done; 410, or 400 `BadDeviceToken`, `Unregistered` or
//! `DeviceTokenNotForTopic`, removes the token from its device, unless the
//! device registered again since the send read it; 403 `ExpiredProviderToken` renews the provider token and tries
//! once more; 429, 5xx and network failures are retried with a doubling
//! backoff, then dropped; anything else is logged and dropped. A failed
//! push never touches the thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use futures_util::StreamExt as _;
use jsonwebtoken::EncodingKey;
use nanode_proto::Secret;
use nanode_proto::events::Event;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use url::Url;
use uuid::Uuid;

use super::live::{self, Followers, LiveTimings};
use super::queue::{Job, Limits, Next, Pushed, Queues};
use super::{Pusher, kind_of, payload};
use crate::config::ApnsConfig;
use crate::core::Core;
use crate::store::{PushDevice, StoreResult};
use crate::sync::lock;

mod request;

use request::ProviderToken;
pub use request::TOKEN_REUSE;
pub(super) use request::{Outcome, Push};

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
    /// `APNS_TOPICS`: a device registered with any other bundle id (before
    /// the list changed) is not pushed to.
    pub topics: Vec<String>,
    /// Jobs held per user; beyond this that user's oldest is dropped.
    pub queue_per_user: usize,
    /// Jobs sending at once, across users.
    pub concurrency: usize,
    /// Devices of one job sent to at once.
    pub devices_at_once: usize,
    /// A user's jobs start at most once per this, sustained...
    pub user_interval: Duration,
    /// ...with this many at once after a quiet spell.
    pub user_burst: u32,
    /// One request's limit, answer included.
    pub request_timeout: Duration,
    /// Retries after a 429, a 5xx or a network failure.
    pub retries: u32,
    /// The first wait before a retry; doubles each time.
    pub retry_backoff: Duration,
    /// When Live Activities are told.
    pub live: LiveTimings,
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
            topics: config.topics.clone(),
            queue_per_user: 32,
            concurrency: 8,
            devices_at_once: 4,
            user_interval: Duration::from_secs(1),
            user_burst: 5,
            request_timeout: Duration::from_secs(10),
            retries: 3,
            retry_backoff: Duration::from_secs(1),
            live: LiveTimings::default(),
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
    /// No topic to push to.
    #[error("APNS_TOPICS names no bundle id")]
    NoTopics,
    /// The HTTP client.
    #[error("APNs HTTP client: {0}")]
    Http(#[from] reqwest::Error),
}

pub(super) struct Inner {
    pub(super) settings: ApnsSettings,
    key: EncodingKey,
    production: reqwest::Client,
    sandbox: reqwest::Client,
    queues: Mutex<Queues>,
    wake: tokio::sync::Notify,
    started: AtomicBool,
    token: Mutex<Option<ProviderToken>>,
    /// The users with a Live Activity.
    pub(super) live: Followers,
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
    let mut b = crate::http::upstream_client_builder()
        .http2_prior_knowledge()
        .timeout(timeout);
    if base.scheme() == "http" {
        // Only a local fake is served without TLS.
        b = b.no_proxy();
    }
    b.build()
}

impl ApnsSender {
    /// A sender for `settings`. Checks the key by signing a token.
    pub fn new(settings: ApnsSettings) -> Result<Self, SetupError> {
        if settings.topics.is_empty() {
            return Err(SetupError::NoTopics);
        }
        let key = EncodingKey::from_ec_pem(settings.private_key.expose().as_bytes())
            .map_err(|_| SetupError::Key)?;
        let production = client(&settings.base_url, settings.request_timeout)?;
        let sandbox = client(&settings.sandbox_base_url, settings.request_timeout)?;
        let queues = Queues::new(Limits {
            per_user: settings.queue_per_user,
            interval: settings.user_interval,
            burst: settings.user_burst,
        });
        let inner = Inner {
            settings,
            key,
            production,
            sandbox,
            queues: Mutex::new(queues),
            wake: tokio::sync::Notify::new(),
            started: AtomicBool::new(false),
            token: Mutex::new(None),
            live: Followers::default(),
        };
        inner.sign().map_err(|_| SetupError::Sign)?;
        Ok(Self {
            inner: Arc::new(inner),
        })
    }
}

impl Pusher for ApnsSender {
    fn started(&self, core: &Core) {
        live::resume(self.inner.clone(), core.clone());
    }

    fn follow(&self, core: &Core, user_id: Uuid) {
        live::follow(&self.inner, core, user_id);
    }

    fn committed(&self, core: &Core, user_id: Uuid, events: &[Event]) {
        self.inner.live.committed(core, user_id, events);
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

/// The sender's task: take jobs as the queues allow and send them, at most
/// `concurrency` at once, until shutdown, which also abandons every send
/// in progress.
async fn run(inner: Arc<Inner>, core: Core) {
    let slots = Arc::new(Semaphore::new(inner.settings.concurrency.max(1)));
    let mut sending = JoinSet::new();
    'run: loop {
        // The job first, then a slot: a slot is never held while idle, as a
        // job waiting to retry needs one back.
        let job = loop {
            let wait_until = match inner.queues().next(Instant::now()) {
                Next::Job(job) => break job,
                Next::At(at) => Some(at),
                Next::Idle => None,
            };
            // A rate limit's end, or (never reached) an hour.
            let until = wait_until.unwrap_or_else(|| Instant::now() + Duration::from_secs(3600));
            tokio::select! {
                biased;
                () = core.shutdown.cancelled() => break 'run,
                () = inner.wake.notified() => {}
                () = tokio::time::sleep_until(until.into()), if wait_until.is_some() => {}
            }
        };
        // Its user counts as in flight from here, so mark it done if the
        // slot never comes.
        let user_id = job.user_id;
        let slot = tokio::select! {
            biased;
            () = core.shutdown.cancelled() => None,
            slot = slots.clone().acquire_owned() => slot.ok(),
        };
        let Some(slot) = slot else {
            inner.queues().done(user_id, Instant::now());
            break;
        };
        while sending.try_join_next().is_some() {}
        let (inner, core, slots) = (inner.clone(), core.clone(), slots.clone());
        sending.spawn(async move {
            let _done = InFlight {
                inner: &inner,
                user_id: job.user_id,
            };
            inner.deliver(&core, job, slot, &slots).await;
        });
    }
    sending.shutdown().await;
    tracing::debug!("push sender stopped");
}

/// Marks the user's job finished when dropped, however the job ends.
struct InFlight<'a> {
    inner: &'a Inner,
    user_id: Uuid,
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.inner.queues().done(self.user_id, Instant::now());
        self.inner.wake.notify_one();
    }
}

/// One device of a job, with the retries it has had.
struct Attempt {
    device: PushDevice,
    retries: u32,
}

/// The devices `job` goes to. One that shows a Live Activity is told there
/// that a turn ended or the user is asked ([`live`]), and not twice.
async fn devices_for(core: &Core, job: &Job) -> StoreResult<Vec<PushDevice>> {
    let mut devices = core.store.push_devices(job.user_id).await?;
    devices.retain(|d| !job.skip.contains(&d.device_id));
    if job.kind.is_on_activity() {
        let live = core.store.live_activities(job.user_id).await?;
        devices.retain(|d| live.iter().all(|a| a.device_id != d.device_id));
    }
    Ok(devices)
}

impl Inner {
    fn queues(&self) -> MutexGuard<'_, Queues> {
        lock(&self.queues)
    }

    fn push(&self, job: Job) {
        let (user_id, thread_id) = (job.user_id, job.thread_id);
        let mut q = self.queues();
        if q.push(job, Instant::now()) == Pushed::DroppedOldest {
            tracing::warn!(
                %user_id,
                %thread_id,
                dropped_total = q.dropped,
                "push queue of a user is full; dropped their oldest push"
            );
        }
    }

    /// Send `job` to the user's devices, `devices_at_once` at a time, while
    /// holding `slot`. Devices to retry wait for their backoff without the
    /// slot and take one again to resend.
    async fn deliver(&self, core: &Core, job: Job, slot: OwnedSemaphorePermit, slots: &Arc<Semaphore>) {
        let notify = match core.store.settings(job.user_id).await {
            Ok(Some(settings)) => settings.notify(),
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(error = %e, thread_id = %job.thread_id, "push dropped: settings unreadable");
                return;
            }
        };
        if !job.kind.wanted(&notify) {
            return;
        }
        let devices = match devices_for(core, &job).await {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!(error = %e, thread_id = %job.thread_id, "push dropped: devices unreadable");
                return;
            }
        };
        let body = payload(job.thread_id, job.seq, job.kind).to_string();
        let mut pending: Vec<Attempt> = devices
            .into_iter()
            .filter(|d| {
                let known = self.settings.topics.contains(&d.bundle_id);
                if !known {
                    tracing::debug!(device_id = %d.device_id, "not pushed: its bundle id is not in APNS_TOPICS");
                }
                known
            })
            .map(|device| Attempt { device, retries: 0 })
            .collect();
        let (job, body) = (&job, body.as_str());
        let mut slot = Some(slot);
        while !pending.is_empty() {
            if slot.is_none() {
                slot = slots.clone().acquire_owned().await.ok();
            }
            let answered: Vec<(Attempt, Option<Duration>)> = futures_util::stream::iter(pending)
                .map(|a| async move {
                    let wait = self.send(core, job, &a.device, body, a.retries).await;
                    (a, wait)
                })
                .buffer_unordered(self.settings.devices_at_once.max(1))
                .collect()
                .await;
            let mut wait = Duration::ZERO;
            pending = Vec::new();
            for (mut a, retry_after) in answered {
                if let Some(after) = retry_after {
                    wait = wait.max(after);
                    a.retries += 1;
                    pending.push(a);
                }
            }
            if !pending.is_empty() {
                // The wait holds no send slot: other users' jobs go on.
                drop(slot.take());
                tokio::time::sleep(wait).await;
            }
        }
    }

    /// Send `job` to one device, retries included.
    pub(super) async fn send_to(&self, core: &Core, job: &Job, device: PushDevice) {
        let body = payload(job.thread_id, job.seq, job.kind).to_string();
        let mut retries = 0;
        while let Some(wait) = self.send(core, job, &device, &body, retries).await {
            tokio::time::sleep(wait).await;
            retries += 1;
        }
    }

    /// One device: send, then act on the answer. Returns how long to wait
    /// before trying again, when it is worth trying again.
    async fn send(
        &self,
        core: &Core,
        job: &Job,
        device: &PushDevice,
        body: &str,
        retries: u32,
    ) -> Option<Duration> {
        let push = Push {
            token: &device.apns_token,
            environment: &device.environment,
            topic: &device.bundle_id,
            push_type: "alert",
            priority: 10,
            collapse_id: Some(format!("{}:{}", job.thread_id, job.kind.as_str())),
            store_for: STORE_FOR,
            body,
        };
        match self.post(&push).await {
            Outcome::Delivered => {
                tracing::debug!(thread_id = %job.thread_id, device_id = %device.device_id,
                    kind = job.kind.as_str(), "push sent");
                None
            }
            Outcome::DeadToken(since) => {
                match core.store.drop_device_token(job.user_id, device, since).await {
                    Ok(true) => tracing::info!(device_id = %device.device_id,
                        "APNs says the device token is of no use; removed it"),
                    Ok(false) => tracing::info!(device_id = %device.device_id,
                        "APNs refused a device token the device has registered again since; kept it"),
                    Err(e) => tracing::warn!(error = %e, device_id = %device.device_id,
                        "could not remove a dead device token"),
                }
                None
            }
            Outcome::Retry(why) if retries < self.settings.retries => {
                tracing::debug!(%why, device_id = %device.device_id, retry = retries + 1, "push will be retried");
                Some(self.backoff(retries))
            }
            Outcome::Retry(why) => {
                tracing::warn!(%why, thread_id = %job.thread_id, device_id = %device.device_id,
                    "push dropped after retries");
                None
            }
            Outcome::Refused(status, reason) => {
                tracing::warn!(status, %reason, thread_id = %job.thread_id,
                    device_id = %device.device_id, "push refused");
                None
            }
        }
    }

    /// The wait before the retry that follows `retries` others.
    pub(super) fn backoff(&self, retries: u32) -> Duration {
        self.settings.retry_backoff * 2u32.saturating_pow(retries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    /// Settings with a key made here, pointed nowhere.
    fn settings() -> ApnsSettings {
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
        ApnsSettings {
            team_id: "TEAM000001".to_owned(),
            key_id: "KEY0000001".to_owned(),
            private_key: Secret::new(pem),
            base_url: url.clone(),
            sandbox_base_url: url,
            topics: vec!["dev.nanode.app".to_owned()],
            queue_per_user: 2,
            concurrency: 1,
            devices_at_once: 1,
            user_interval: Duration::from_millis(1),
            user_burst: 1,
            request_timeout: Duration::from_secs(1),
            retries: 0,
            retry_backoff: Duration::from_millis(1),
            live: LiveTimings::default(),
        }
    }

    pub(super) fn sender() -> ApnsSender {
        ApnsSender::new(settings()).unwrap()
    }

    #[test]
    fn a_key_that_is_not_pem_is_refused() {
        let mut s = settings();
        s.private_key = Secret::new("not a key".to_owned());
        assert!(matches!(ApnsSender::new(s), Err(SetupError::Key)));
    }

    #[test]
    fn a_sender_needs_a_topic() {
        let mut s = settings();
        s.topics.clear();
        assert!(matches!(ApnsSender::new(s), Err(SetupError::NoTopics)));
    }
}
