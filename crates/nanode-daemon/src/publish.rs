//! Publishing a stored artifact (daemon-protocol.md, Stored artifacts):
//! `artifact.begin`, a PUT of the bytes to the signed URL, `artifact.commit`.
//! The three share one deadline, across reconnects; a commit that gets no
//! answer by then is reported as one that may have been published. Used for
//! recordings (`record_screen`) and for screenshots the agent shares.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use nanode_proto::ErrorInfo;
use nanode_proto::daemon::{ArtifactBegin, ArtifactBeginResult, ArtifactCommit, DaemonCall};
use serde_json::Value;
use tokio::sync::oneshot;
use uuid::Uuid;

/// Sends a request to the control plane and gives its answer. The core
/// sends it with a key of its own and resends it across reconnects until
/// the deadline given; then it drops the reply unanswered.
pub type ControlFn =
    Arc<dyn Fn(DaemonCall, Instant) -> oneshot::Receiver<Result<Value, ErrorInfo>> + Send + Sync>;

/// The run (turn) open now, if any, as the core last published it. The
/// local socket answers any agent process at any time; an artifact belongs
/// to a run.
pub type RunFn = Arc<dyn Fn() -> Option<Uuid> + Send + Sync>;

/// The bytes to publish.
pub enum Bytes<'a> {
    /// A file root owns, of the length named in the begin.
    File(&'a Path),
    Memory(&'a [u8]),
}

/// A published artifact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Published {
    pub artifact_id: Uuid,
    /// The commit was answered. If not, it may or may not have been made.
    pub confirmed: bool,
}

/// Publishes `bytes` as the artifact `begin` describes, by `deadline`.
pub async fn publish(
    control: &ControlFn,
    http: &reqwest::Client,
    begin: ArtifactBegin,
    bytes: Bytes<'_>,
    deadline: Instant,
) -> Result<Published, String> {
    // The upload sends the media type the begin named: it is signed into
    // the upload URL.
    let mime = begin.mime.clone();
    let length = begin.bytes;
    let begun: ArtifactBeginResult =
        serde_json::from_value(ask(control, DaemonCall::ArtifactBegin(begin), deadline).await?)
            .map_err(|e| format!("a malformed artifact.begin result: {e}"))?;
    let url = begun.put_url.expose();
    let upload = async {
        match bytes {
            Bytes::File(path) => {
                crate::capsule::transfer::upload_as(http, url, path, length, Some(&mime)).await
            }
            Bytes::Memory(data) => {
                crate::capsule::transfer::upload_bytes_as(http, url, data, Some(&mime)).await
            }
        }
    };
    tokio::time::timeout_at(deadline.into(), upload)
        .await
        .map_err(|_| "the upload did not finish in time".to_owned())??;
    let commit = DaemonCall::ArtifactCommit(ArtifactCommit {
        artifact_id: begun.artifact_id,
    });
    let confirmed = match ask(control, commit, deadline).await {
        Ok(_) => true,
        Err(NoResult::Unknown(why)) => {
            tracing::warn!(artifact_id = %begun.artifact_id, %why, "an artifact's commit got no answer");
            false
        }
        Err(NoResult::Refused(why)) => return Err(why),
    };
    Ok(Published {
        artifact_id: begun.artifact_id,
        confirmed,
    })
}

/// Why a request to the control plane has no result.
enum NoResult {
    /// The control plane answered with an error.
    Refused(String),
    /// No answer came by the deadline, or the daemon is stopping: the
    /// request may have been carried out.
    Unknown(String),
}

impl From<NoResult> for String {
    fn from(why: NoResult) -> Self {
        match why {
            NoResult::Refused(why) | NoResult::Unknown(why) => why,
        }
    }
}

async fn ask(control: &ControlFn, call: DaemonCall, deadline: Instant) -> Result<Value, NoResult> {
    let method = call.tag().to_owned();
    let answer = control(call, deadline);
    match tokio::time::timeout_at(deadline.into(), answer).await {
        Ok(Ok(Ok(value))) => Ok(value),
        Ok(Ok(Err(e))) => Err(NoResult::Refused(format!(
            "{method} failed: {}: {}",
            e.code, e.message
        ))),
        Ok(Err(_)) | Err(_) => Err(NoResult::Unknown(format!("{method} got no answer in time"))),
    }
}
