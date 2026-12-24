//! The envelopes of a request and its answer (daemon-protocol.md, WebSocket
//! framing): `req` in either direction, and `res`.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use super::{ControlCall, DaemonCall};
use crate::common::ErrorInfo;
use crate::events::{empty_object, object_or_empty};
use crate::json::encoded_len;
use crate::tagged::{Payload, TaggedUnion};

/// The `id` that pairs a `res` with its `req` on one connection. The contract
/// does not give its type; this crate uses an unsigned integer.
pub type RequestId = u64;

/// `req` from the daemon. `Debug` prints the method, never the params.
#[derive(Clone, PartialEq)]
pub struct DaemonRequest {
    /// Pairs the `res` on this connection.
    pub id: RequestId,
    /// Chosen by the daemon for one logical request and reused on every
    /// resend; the control plane answers a repeat with the stored result.
    pub key: String,
    /// The method and its params.
    pub call: DaemonCall,
}

/// `req` from the control plane. `Debug` prints the method, never the
/// params.
#[derive(Clone, PartialEq)]
pub struct ControlRequest {
    /// Pairs the `res` on this connection.
    pub id: RequestId,
    /// The method and its params.
    pub call: ControlCall,
}

/// The size of a call's params as written; 0 when they cannot be written.
fn params_len<C: TaggedUnion>(call: &C) -> usize {
    encoded_len(&Payload(call)).unwrap_or(0)
}

impl std::fmt::Debug for DaemonRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonRequest")
            .field("id", &self.id)
            .field("key", &self.key)
            .field("method", &self.call.tag())
            .field("params_bytes", &params_len(&self.call))
            .finish()
    }
}

impl std::fmt::Debug for ControlRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ControlRequest")
            .field("id", &self.id)
            .field("method", &self.call.tag())
            .field("params_bytes", &params_len(&self.call))
            .finish()
    }
}

/// Either request as it is written.
#[derive(Serialize)]
#[serde(bound(serialize = "C: TaggedUnion"))]
struct RequestFields<'a, C> {
    id: RequestId,
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<&'a str>,
    method: &'a str,
    params: Payload<'a, C>,
}

/// Either request as it is read.
#[derive(Deserialize)]
struct RawRequest {
    id: RequestId,
    #[serde(default)]
    key: Option<String>,
    method: String,
    #[serde(default = "empty_object", deserialize_with = "object_or_empty")]
    params: Value,
}

impl Serialize for DaemonRequest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        RequestFields {
            id: self.id,
            key: Some(&self.key),
            method: self.call.tag(),
            params: Payload(&self.call),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for DaemonRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawRequest::deserialize(deserializer)?;
        let key = raw.key.ok_or_else(|| serde::de::Error::missing_field("key"))?;
        let call = DaemonCall::from_parts(&raw.method, raw.params).map_err(serde::de::Error::custom)?;
        Ok(Self {
            id: raw.id,
            key,
            call,
        })
    }
}

impl Serialize for ControlRequest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        RequestFields {
            id: self.id,
            key: None,
            method: self.call.tag(),
            params: Payload(&self.call),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ControlRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawRequest::deserialize(deserializer)?;
        let call = ControlCall::from_parts(&raw.method, raw.params).map_err(serde::de::Error::custom)?;
        Ok(Self { id: raw.id, call })
    }
}

/// `res`, either way. A method whose result is "none" answers `ok: true`
/// with no `result`. `Debug` prints the size of `result`, never its content
/// (`secrets.list` answers with the user's secrets, `capsule.begin` with
/// signed URLs), and the error's code.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    /// The `id` of the `req`.
    pub id: RequestId,
    /// Whether it succeeded.
    pub ok: bool,
    /// The method's result; type it with [`Response::result_as`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Why it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
}

impl std::fmt::Debug for Response {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Response")
            .field("id", &self.id)
            .field("ok", &self.ok)
            .field(
                "result_bytes",
                &self
                    .result
                    .as_ref()
                    .map(|result| encoded_len(result).unwrap_or(0)),
            )
            .field("error_code", &self.error.as_ref().map(|e| e.code.as_str()))
            .finish()
    }
}

impl Response {
    /// A success carrying a result.
    pub fn success<T: Serialize>(id: RequestId, result: &T) -> Result<Self, serde_json::Error> {
        Ok(Self {
            id,
            ok: true,
            result: Some(serde_json::to_value(result)?),
            error: None,
        })
    }

    /// A success for a method with no result.
    pub fn done(id: RequestId) -> Self {
        Self {
            id,
            ok: true,
            result: None,
            error: None,
        }
    }

    /// A failure.
    pub fn failure(id: RequestId, error: ErrorInfo) -> Self {
        Self {
            id,
            ok: false,
            result: None,
            error: Some(error),
        }
    }

    /// The result as the type its method returns; `{}` when absent.
    pub fn result_as<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        match &self.result {
            None | Some(Value::Null) => T::deserialize(Map::new()),
            Some(result) => T::deserialize(result),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use uuid::Uuid;

    use super::*;
    use crate::common::ArtifactKind;
    use crate::daemon::{
        ArtifactLink, CapsuleBeginResult, CapsuleCommitResult, ControlToDaemon, DaemonEvent, DaemonToControl,
        MissingBlob, SecretValue, SecretsListResult,
    };
    use crate::macros::Empty;
    use crate::secret::Secret;

    #[test]
    fn unknown_method_round_trips() {
        let raw =
            json!({"t": "req", "id": 3, "key": "k-1", "method": "browser.snapshot", "params": {"tab": 2}});
        let msg: DaemonToControl = serde_json::from_value(raw.clone()).unwrap();
        let DaemonToControl::Req(req) = &msg else {
            panic!("{msg:?}")
        };
        assert!(matches!(&req.call, DaemonCall::Unknown { tag, .. } if tag == "browser.snapshot"));
        assert_eq!(serde_json::to_value(&msg).unwrap(), raw);
    }

    #[test]
    fn daemon_request_needs_a_key() {
        let raw = json!({"t": "req", "id": 3, "method": "secrets.list", "params": {}});
        assert!(serde_json::from_value::<DaemonToControl>(raw).is_err());
    }

    #[test]
    fn params_none_reads_absent_or_null() {
        for raw in [
            json!({"t": "req", "id": 1, "method": "git.diff"}),
            json!({"t": "req", "id": 1, "method": "git.diff", "params": null}),
        ] {
            let msg: ControlToDaemon = serde_json::from_value(raw).unwrap();
            assert!(matches!(
                msg,
                ControlToDaemon::Req(ControlRequest {
                    call: ControlCall::GitDiff(_),
                    ..
                })
            ));
            assert_eq!(
                serde_json::to_value(&msg).unwrap(),
                json!({"t": "req", "id": 1, "method": "git.diff", "params": {}})
            );
        }
    }

    #[test]
    fn response_helpers() {
        let res = Response::success(4, &CapsuleCommitResult { capsule_n: 8 }).unwrap();
        assert_eq!(res.result_as::<CapsuleCommitResult>().unwrap().capsule_n, 8);
        let done = Response::done(5);
        assert_eq!(serde_json::to_value(&done).unwrap(), json!({"id": 5, "ok": true}));
        assert_eq!(done.result_as::<Empty>().unwrap(), Empty {});
    }

    #[test]
    fn envelopes_never_print_params_results_or_payloads() {
        let secret = "sk-ant-fake-user-secret-value";
        let url = "https://blobs.example/put?X-Signature=nanode-dummy-sig";
        let secrets = Response::success(
            7,
            &SecretsListResult {
                secrets: vec![SecretValue {
                    name: "API_KEY".into(),
                    value: Secret::new(secret),
                }],
            },
        )
        .unwrap();
        let begin = Response::success(
            8,
            &CapsuleBeginResult {
                missing: vec![MissingBlob {
                    sha256: serde_json::from_value(json!("ab".repeat(32))).unwrap(),
                    put_url: Secret::new(url),
                }],
            },
        )
        .unwrap();
        let unknown_req: ControlToDaemon = serde_json::from_value(
            json!({"t": "req", "id": 9, "method": "vault.read", "params": {"token": secret}}),
        )
        .unwrap();
        let known_req = DaemonToControl::Req(DaemonRequest {
            id: 10,
            key: "k-10".into(),
            call: DaemonCall::ArtifactLink(ArtifactLink {
                kind: ArtifactKind::from("link"),
                title: "t".into(),
                url: url.into(),
            }),
        });
        let unknown_msg: DaemonToControl =
            serde_json::from_value(json!({"t": "telemetry", "blob": secret})).unwrap();
        let event = DaemonEvent {
            n: 1,
            ts: crate::time::parse_ts("2026-12-03T01:00:00.000Z").unwrap(),
            event_type: "future.event".into(),
            turn_id: None,
            data: json!({"text": secret}),
        };
        let printed = [
            format!("{secrets:?}"),
            format!("{begin:?}"),
            format!("{:?}", ControlToDaemon::Res(secrets.clone())),
            format!("{:?}", DaemonToControl::Res(begin.clone())),
            format!("{unknown_req:?}"),
            format!("{known_req:?}"),
            format!("{unknown_msg:?}"),
            format!("{event:?}"),
            format!("{:?}", event.clone().into_event(Uuid::nil(), 1, event.ts)),
        ];
        for p in &printed {
            assert!(!p.contains("sk-ant-fake"), "{p}");
            assert!(!p.contains("blobs.example") && !p.contains("nanode-dummy"), "{p}");
        }
        // What is printed is enough to follow a conversation.
        assert!(
            printed[0].contains("id: 7") && printed[0].contains("ok: true"),
            "{}",
            printed[0]
        );
        assert!(printed[4].contains("vault.read"), "{}", printed[4]);
        assert!(
            printed[5].contains("artifact.link") && printed[5].contains("k-10"),
            "{}",
            printed[5]
        );
        assert!(printed[6].contains("telemetry"), "{}", printed[6]);
        assert!(printed[7].contains("future.event"), "{}", printed[7]);
    }
}
