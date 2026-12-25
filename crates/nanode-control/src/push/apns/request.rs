//! One request to APNs: the provider token it carries, and what the
//! answer means.

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use jsonwebtoken::{Algorithm, Header};
use nanode_proto::Secret;
use uuid::Uuid;

use super::Inner;
use crate::config::trimmed;
use crate::sync::lock;

/// A provider token is reused this long. Apple refuses one older than 60
/// minutes and one renewed within 20.
pub const TOKEN_REUSE: Duration = Duration::from_secs(50 * 60);

pub(super) struct ProviderToken {
    jwt: Arc<str>,
    made: Instant,
}

/// One push to one device.
pub(in crate::push) struct Push<'a> {
    pub token: &'a Secret,
    pub environment: &'a str,
    pub topic: &'a str,
    pub push_type: &'static str,
    /// 10: at once. 5: as suits the device's battery.
    pub priority: u8,
    pub collapse_id: Option<String>,
    /// How long Apple keeps it for a device that is offline.
    pub store_for: Duration,
    /// The payload.
    pub body: &'a str,
}

/// What APNs says to a request.
#[derive(Debug)]
enum Answer {
    Is(Outcome),
    ExpiredProviderToken,
}

/// What an answer means for the sender.
#[derive(Debug)]
pub(in crate::push) enum Outcome {
    Delivered,
    /// The token is of no use for this device row; with the moment APNs
    /// says it went bad, when it says.
    DeadToken(Option<DateTime<Utc>>),
    /// Worth another try: 429, 5xx, or no answer.
    Retry(String),
    /// Nothing to do but log it.
    Refused(u16, String),
}

impl Inner {
    /// A fresh provider token.
    pub(super) fn sign(&self) -> jsonwebtoken::errors::Result<String> {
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

    /// One request to APNs, or two: one that finds the provider token
    /// expired is made again with a new one.
    pub(in crate::push) async fn post(&self, push: &Push<'_>) -> Outcome {
        let mut renewed = false;
        loop {
            let Some(jwt) = self.provider_token() else {
                return Outcome::Refused(0, "no provider token".to_owned());
            };
            match self.request(push, &jwt).await {
                Answer::Is(outcome) => return outcome,
                Answer::ExpiredProviderToken if !renewed => {
                    tracing::info!("APNs provider token expired; renewing it");
                    self.renew(&jwt);
                    renewed = true;
                }
                Answer::ExpiredProviderToken => {
                    return Outcome::Refused(403, "ExpiredProviderToken, of a renewed one".to_owned());
                }
            }
        }
    }

    async fn request(&self, push: &Push<'_>, jwt: &str) -> Answer {
        let (base, http) = if push.environment == "sandbox" {
            (&self.settings.sandbox_base_url, &self.sandbox)
        } else {
            (&self.settings.base_url, &self.production)
        };
        let url = format!("{}/3/device/{}", trimmed(base), push.token.expose());
        let expiration = Utc::now().timestamp() + i64::try_from(push.store_for.as_secs()).unwrap_or(0);
        let mut request = http
            .post(url)
            .header("authorization", format!("bearer {jwt}"))
            .header("apns-topic", push.topic)
            .header("apns-push-type", push.push_type)
            .header("apns-priority", push.priority.to_string())
            .header("apns-expiration", expiration.to_string())
            .header("apns-id", Uuid::new_v4().to_string())
            .header("content-type", "application/json")
            .body(push.body.to_owned());
        if let Some(id) = &push.collapse_id {
            request = request.header("apns-collapse-id", id);
        }
        let sent = request.send().await;
        let response = match sent {
            Ok(r) => r,
            // The error names the URL, which holds the device token.
            Err(e) => return Answer::Is(Outcome::Retry(describe(&e))),
        };
        let status = response.status().as_u16();
        if status == 200 {
            return Answer::Is(Outcome::Delivered);
        }
        let answer: serde_json::Value = response.json().await.unwrap_or_default();
        let reason = answer
            .get("reason")
            .and_then(|r| r.as_str())
            .unwrap_or_default()
            .to_owned();
        answer_of(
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

fn answer_of(status: u16, reason: &str, timestamp_ms: Option<i64>) -> Answer {
    Answer::Is(match (status, reason) {
        (200, _) => Outcome::Delivered,
        (410, _) => Outcome::DeadToken(timestamp_ms.and_then(DateTime::from_timestamp_millis)),
        // Apple: do not retry `BadDeviceToken` or `DeviceTokenNotForTopic`;
        // both are about this token. `TopicDisallowed` and `BadTopic` are
        // about the topic, which is the operator's (`APNS_TOPICS`): they
        // fall to `Refused`, which keeps the token, so a mistake in the
        // service's settings does not unregister every device.
        (400, "BadDeviceToken" | "Unregistered" | "DeviceTokenNotForTopic") => Outcome::DeadToken(None),
        (403, "ExpiredProviderToken") => return Answer::ExpiredProviderToken,
        (429 | 500..=599, _) => Outcome::Retry(format!("{status} {reason}")),
        _ => Outcome::Refused(status, reason.to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::sender;
    use super::*;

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
    fn answers_map_to_what_the_sender_does() {
        let outcome = |status, reason, at| match answer_of(status, reason, at) {
            Answer::Is(outcome) => outcome,
            Answer::ExpiredProviderToken => panic!("{status} {reason}"),
        };
        assert!(matches!(outcome(200, "", None), Outcome::Delivered));
        assert!(matches!(
            outcome(410, "Unregistered", Some(1_800_000_000_000)),
            Outcome::DeadToken(Some(_))
        ));
        assert!(matches!(
            outcome(410, "ExpiredToken", None),
            Outcome::DeadToken(None)
        ));
        for reason in ["BadDeviceToken", "Unregistered", "DeviceTokenNotForTopic"] {
            assert!(
                matches!(outcome(400, reason, None), Outcome::DeadToken(None)),
                "{reason}"
            );
        }
        // A problem with the topic is the operator's: the token is kept.
        for reason in ["TopicDisallowed", "BadTopic"] {
            assert!(
                matches!(outcome(400, reason, None), Outcome::Refused(400, _)),
                "{reason}"
            );
        }
        assert!(matches!(
            answer_of(403, "ExpiredProviderToken", None),
            Answer::ExpiredProviderToken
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
