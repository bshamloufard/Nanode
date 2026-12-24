//! Artifacts whose bytes are in Nanode's storage (daemon-protocol.md,
//! `artifact.begin` and `artifact.commit`; client-protocol.md, the artifact
//! URL endpoint; data-model.md, the sweep and Deleting).
//!
//! Bytes go up through a signed PUT for one key and one size, and come
//! down through a signed GET made per request for the thread's owner. The
//! key (`artifacts/{user_id}/{thread_id}/{artifact_id}`) is derived from
//! the row and never stored, put in an event or logged; neither is a signed
//! URL. As for capsules, no storage call is made inside a database
//! transaction: storage is read first and the row is checked again under
//! the lock. The daemon's two requests are answered in `daemon_ws`, from
//! the helpers here.

use std::time::Duration;

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use nanode_proto::client::SignedUrl;
use nanode_proto::common::ArtifactKind;
use nanode_proto::daemon::ArtifactBegin;
use nanode_proto::{ErrorCode, Secret};
use uuid::Uuid;

use crate::api::{P, User};
use crate::core::Core;
use crate::error::{ApiError, ApiResult};
use crate::objects::{ObjectError, artifact_prefix};
use crate::store::{ArtifactRow, NewStoredArtifact};

/// Limits and lifetimes. The contracts fix the two caps and the video's
/// thirty days; tests shorten the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactLimits {
    /// The largest artifact (512 MiB).
    pub max_bytes: u64,
    /// A thread's artifacts together, pending ones included (5 GiB).
    pub thread_max_bytes: u64,
    /// How long an upload URL from `artifact.begin` is good for (15
    /// minutes).
    pub put_url_ttl: Duration,
    /// How long a download URL is good for (5 minutes).
    pub get_url_ttl: Duration,
    /// How long a video's bytes are kept (30 days).
    pub video_ttl: Duration,
    /// How long a begun artifact may wait for its commit before the sweep
    /// deletes it (1 hour; longer than `put_url_ttl`).
    pub pending_ttl: Duration,
    /// The longest title, in characters (500).
    pub title_max_chars: usize,
    /// The longest media type, in bytes (255).
    pub mime_max_bytes: usize,
}

impl Default for ArtifactLimits {
    fn default() -> Self {
        Self {
            max_bytes: 512 * 1024 * 1024,
            thread_max_bytes: 5 * 1024 * 1024 * 1024,
            put_url_ttl: Duration::from_secs(15 * 60),
            get_url_ttl: Duration::from_secs(5 * 60),
            video_ttl: Duration::from_secs(30 * 24 * 60 * 60),
            pending_ttl: Duration::from_secs(60 * 60),
            title_max_chars: 500,
            mime_max_bytes: 255,
        }
    }
}

/// Rows one sweep handles per step.
const SWEEP_BATCH: i64 = 1000;

/// The media types an artifact of `kind` may have. The upload is signed
/// with the type and the download is answered with it, as an attachment,
/// so none of them is a type a browser would run (HTML, SVG and the like).
pub fn allowed_mimes(kind: &ArtifactKind) -> &'static [&'static str] {
    match kind {
        ArtifactKind::Video => &["video/mp4"],
        ArtifactKind::Screenshot => &["image/png", "image/jpeg"],
        ArtifactKind::File | ArtifactKind::Diff => &[
            "text/plain",
            "application/octet-stream",
            "application/zip",
            "application/pdf",
            "image/png",
            "image/jpeg",
            "video/mp4",
        ],
        _ => &[],
    }
}

/// The type a download is answered with: the row's, or plain bytes for a
/// row without one.
fn download_type(row: &ArtifactRow) -> &str {
    row.mime.as_deref().unwrap_or("application/octet-stream")
}

/// Check `artifact.begin`'s params. A refusal is `(code, message)`.
pub fn check_begin(
    limits: &ArtifactLimits,
    b: ArtifactBegin,
) -> Result<NewStoredArtifact, (ErrorCode, String)> {
    // Pull requests come from pr.open and previews live elsewhere
    // (artifact.link); a kind this build does not know is not stored.
    let storable = matches!(
        b.kind,
        ArtifactKind::Video | ArtifactKind::Screenshot | ArtifactKind::File | ArtifactKind::Diff
    );
    if !storable {
        return Err((
            ErrorCode::InvalidRequest,
            format!("Artifacts of kind {} are not stored.", b.kind),
        ));
    }
    let title = b.title.trim();
    if title.is_empty() || title.chars().count() > limits.title_max_chars {
        return Err((
            ErrorCode::InvalidRequest,
            format!("title must be 1 to {} characters.", limits.title_max_chars),
        ));
    }
    let mime_ok = b.mime.len() <= limits.mime_max_bytes
        && b.mime
            .split_once('/')
            .is_some_and(|(t, s)| !t.is_empty() && !s.is_empty())
        && b.mime.bytes().all(|c| c.is_ascii_graphic() || c == b' ');
    if !mime_ok {
        return Err((ErrorCode::InvalidRequest, "mime must be a media type.".to_owned()));
    }
    if !allowed_mimes(&b.kind).contains(&b.mime.as_str()) {
        return Err((
            ErrorCode::InvalidRequest,
            format!(
                "An artifact of kind {} may be {}.",
                b.kind,
                allowed_mimes(&b.kind).join(", ")
            ),
        ));
    }
    if b.bytes > limits.max_bytes {
        return Err((
            ErrorCode::QuotaExceeded,
            format!("An artifact may hold at most {} bytes.", limits.max_bytes),
        ));
    }
    Ok(NewStoredArtifact {
        duration_ms: b.duration_ms.filter(|_| b.kind == ArtifactKind::Video),
        kind: b.kind,
        title: title.to_owned(),
        mime: b.mime,
        bytes: b.bytes,
    })
}

/// How long before the end of a pending artifact's window its upload URLs
/// end, for the clocks of the control plane and the database to differ.
pub const PENDING_MARGIN: Duration = Duration::from_secs(2 * 60);

/// The shortest upload URL handed out: a repeat of `artifact.begin` with
/// less of the window left is refused.
pub const MIN_PUT_URL_TTL: Duration = Duration::from_secs(60);

/// How long an upload URL for `row` may live from `now`: the usual
/// `put_url_ttl`, and never past the end of the row's pending window (less
/// [`PENDING_MARGIN`]), after which the sweep drops the row and would leave
/// an object uploaded later outside every row. `None` when less than
/// [`MIN_PUT_URL_TTL`] is left.
pub fn put_url_ttl(limits: &ArtifactLimits, row: &ArtifactRow, now: DateTime<Utc>) -> Option<Duration> {
    let window = chrono::Duration::from_std(limits.pending_ttl.saturating_sub(PENDING_MARGIN)).ok()?;
    let left = (row.created_at + window - now).to_std().ok()?;
    (left >= MIN_PUT_URL_TTL).then(|| left.min(limits.put_url_ttl))
}

/// A fresh upload URL for a pending artifact, good for `ttl`, at the size
/// and media type begin recorded: the daemon sends exactly that
/// `Content-Type`.
pub fn sign_put(core: &Core, row: &ArtifactRow, ttl: Duration) -> Result<Secret, ObjectError> {
    let bytes = row
        .bytes
        .and_then(|b| u64::try_from(b).ok())
        .ok_or_else(|| ObjectError::Other("a pending artifact has no size".to_owned()))?;
    let mime = row
        .mime
        .as_deref()
        .ok_or_else(|| ObjectError::Other("a pending artifact has no media type".to_owned()))?;
    core.objects
        .presign_put(&row.key(), bytes, Some(mime), ttl)
        .map(Secret::new)
}

/// The artifact routes of the HTTP API.
pub fn routes() -> Router<Core> {
    Router::new().route("/v1/threads/{id}/artifacts/{artifact_id}/url", get(artifact_url))
}

fn not_found() -> ApiError {
    ApiError::new(
        ErrorCode::ArtifactNotFound,
        "No such artifact in this thread, or its bytes have expired.",
    )
}

/// `GET /v1/threads/{id}/artifacts/{artifact_id}/url`: a signed GET for the
/// owner of the thread, good for a few minutes and never past the
/// artifact's own expiry. `artifact_not_found` for anything else: another
/// user's thread or artifact, an unknown one, one never committed, one
/// linked rather than stored, one whose bytes expired, and a thread being
/// deleted.
async fn artifact_url(
    State(core): State<Core>,
    User(user): User,
    P((thread_id, artifact_id)): P<(Uuid, Uuid)>,
) -> ApiResult<Json<SignedUrl>> {
    let visible = core
        .store
        .user_thread(user, thread_id)
        .await?
        .is_some_and(|t| t.state() != nanode_proto::common::ThreadState::Deleting);
    if !visible {
        return Err(not_found());
    }
    let now = Utc::now();
    let row = core
        .store
        .user_artifact(user, thread_id, artifact_id)
        .await?
        .filter(|r| r.downloadable(now))
        .ok_or_else(not_found)?;
    let mut ttl = core.tunables.artifacts.get_url_ttl;
    if let Some(left) = row.expires_at.and_then(|e| (e - now).to_std().ok()) {
        ttl = ttl.min(left);
    }
    let url = core
        .objects
        .presign_get(&row.key(), ttl, Some(download_type(&row)))
        .map_err(|e| {
            tracing::warn!(%thread_id, %artifact_id, error = %e, "signing an artifact download failed");
            ApiError::new(ErrorCode::Unavailable, "Storage is unavailable; retry later.")
        })?;
    let expires_at = now + chrono::Duration::from_std(ttl).unwrap_or_default();
    Ok(Json(SignedUrl {
        url: Secret::new(url),
        expires_at,
    }))
}

/// What one artifact sweep did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ArtifactSweep {
    /// Stored artifacts past `expires_at` whose bytes were deleted (or
    /// noted for deletion) and marked so.
    pub expired: u64,
    /// Artifacts begun and never committed, deleted.
    pub abandoned: u64,
}

/// The sweep's artifact steps: delete artifacts begun and never committed
/// within `pending_ttl`, and the bytes of stored artifacts past
/// `expires_at`. Each step notes the objects in `capsule_orphans` in the
/// transaction that changes the rows, then deletes them; one that fails to
/// go stays noted and the capsule sweep retries it.
pub async fn sweep(core: &Core) -> ArtifactSweep {
    let mut report = ArtifactSweep::default();
    match core
        .store
        .drop_stale_artifacts(core.tunables.artifacts.pending_ttl, SWEEP_BATCH)
        .await
    {
        Ok(rows) => {
            report.abandoned = rows.len() as u64;
            delete_objects(core, &rows).await;
        }
        Err(e) => tracing::warn!(error = %e, "sweep: dropping abandoned artifacts failed"),
    }
    match core.store.expire_artifacts(SWEEP_BATCH).await {
        Ok(rows) => {
            report.expired = rows.len() as u64;
            delete_objects(core, &rows).await;
        }
        Err(e) => tracing::warn!(error = %e, "sweep: expiring artifacts failed"),
    }
    // Every thread noted for a recount, by this sweep or by an earlier one
    // whose recount failed or never ran: the note stays until a recount
    // succeeds.
    match core.store.recounts_owed(SWEEP_BATCH).await {
        Ok(threads) => {
            for thread_id in threads {
                match core.store.recount_storage(thread_id).await {
                    Ok(thread) => core.publish(
                        thread_id,
                        &crate::store::Committed {
                            thread,
                            ..Default::default()
                        },
                    ),
                    Err(e) => {
                        tracing::warn!(%thread_id, error = %e, "sweep: counting stored bytes failed; the next sweep tries again")
                    }
                }
            }
        }
        Err(e) => tracing::warn!(error = %e, "sweep: reading the recounts owed failed"),
    }
    report
}

async fn delete_objects(core: &Core, rows: &[ArtifactRow]) {
    let mut gone = Vec::new();
    for row in rows {
        let key = row.key();
        match core.objects.delete(&key).await {
            Ok(()) => gone.push(key),
            Err(e) => tracing::warn!(
                thread_id = %row.thread_id,
                artifact_id = %row.id,
                error = %e,
                "could not delete an artifact's bytes; the sweep tries again"
            ),
        }
    }
    if !gone.is_empty()
        && let Err(e) = core.store.forget_orphans(&gone).await
    {
        tracing::warn!(error = %e, "sweep: forgetting deleted artifact objects failed");
    }
}

/// Delete every artifact object of the thread (Deleting, step 2). The rows
/// go with the thread's row; they are marked as holding no bytes first, and
/// the storage meter's last row is written when the capsules are deleted
/// after this.
pub async fn delete_all(core: &Core, user_id: Uuid, thread_id: Uuid) -> Result<(), ObjectError> {
    core.store
        .artifacts_deleting(thread_id)
        .await
        .map_err(|e| ObjectError::Other(format!("marking the thread's artifacts: {e}")))?;
    let prefix = artifact_prefix(user_id, thread_id);
    let mut next = None;
    loop {
        let page = core.objects.list(&prefix, next).await?;
        for object in &page.objects {
            core.objects.delete(&object.key).await?;
        }
        next = page.next;
        if next.is_none() {
            break;
        }
    }
    let left = core.objects.list(&prefix, None).await?;
    if !left.objects.is_empty() {
        return Err(ObjectError::Other(format!(
            "{} artifact objects remain under the thread's prefix",
            left.objects.len()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn begin(kind: ArtifactKind, title: &str, mime: &str, bytes: u64) -> ArtifactBegin {
        ArtifactBegin {
            kind,
            title: title.to_owned(),
            mime: mime.to_owned(),
            bytes,
            duration_ms: Some(1500),
        }
    }

    #[test]
    fn begin_checks_kind_title_mime_and_size() {
        let limits = ArtifactLimits::default();
        let ok = check_begin(&limits, begin(ArtifactKind::Video, " Demo ", "video/mp4", 10)).expect("ok");
        assert_eq!(ok.title, "Demo");
        assert_eq!(ok.duration_ms, Some(1500));
        let shot = check_begin(&limits, begin(ArtifactKind::Screenshot, "s", "image/png", 1)).expect("ok");
        assert_eq!(shot.duration_ms, None, "only a video has a length");

        let code = |b| check_begin(&limits, b).map(|_| ()).map_err(|(c, _)| c);
        for kind in [
            ArtifactKind::PullRequest,
            ArtifactKind::Preview,
            ArtifactKind::from("hologram"),
        ] {
            assert_eq!(
                code(begin(kind, "t", "video/mp4", 1)),
                Err(ErrorCode::InvalidRequest)
            );
        }
        assert_eq!(
            code(begin(ArtifactKind::File, "  ", "text/plain", 1)),
            Err(ErrorCode::InvalidRequest)
        );
        let long = "x".repeat(501);
        assert_eq!(
            code(begin(ArtifactKind::File, &long, "text/plain", 1)),
            Err(ErrorCode::InvalidRequest)
        );
        for mime in ["", "text", "/plain", "text/", "text/pl\nain"] {
            assert_eq!(
                code(begin(ArtifactKind::File, "t", mime, 1)),
                Err(ErrorCode::InvalidRequest),
                "{mime:?}"
            );
        }
        assert_eq!(
            code(begin(ArtifactKind::Video, "t", "video/mp4", limits.max_bytes)),
            Ok(())
        );

        // Only the media types allowed for the kind.
        let allowed = [
            (ArtifactKind::Video, "video/mp4"),
            (ArtifactKind::Screenshot, "image/png"),
            (ArtifactKind::Screenshot, "image/jpeg"),
            (ArtifactKind::File, "text/plain"),
            (ArtifactKind::File, "application/octet-stream"),
            (ArtifactKind::File, "application/zip"),
            (ArtifactKind::File, "application/pdf"),
            (ArtifactKind::File, "image/png"),
            (ArtifactKind::File, "image/jpeg"),
            (ArtifactKind::File, "video/mp4"),
            (ArtifactKind::Diff, "text/plain"),
            (ArtifactKind::Diff, "application/zip"),
        ];
        for (kind, mime) in allowed {
            assert_eq!(code(begin(kind.clone(), "t", mime, 1)), Ok(()), "{kind} {mime}");
        }
        let refused = [
            (ArtifactKind::Video, "video/webm"),
            (ArtifactKind::Video, "image/png"),
            (ArtifactKind::Screenshot, "image/svg+xml"),
            (ArtifactKind::Screenshot, "video/mp4"),
            (ArtifactKind::File, "text/html"),
            (ArtifactKind::File, "image/svg+xml"),
            (ArtifactKind::File, "application/xhtml+xml"),
            (ArtifactKind::File, "text/plain; charset=utf-8"),
            (ArtifactKind::Diff, "text/html"),
            (ArtifactKind::Diff, "TEXT/PLAIN"),
        ];
        for (kind, mime) in refused {
            assert_eq!(
                code(begin(kind.clone(), "t", mime, 1)),
                Err(ErrorCode::InvalidRequest),
                "{kind} {mime}"
            );
        }
        assert_eq!(
            code(begin(ArtifactKind::Video, "t", "video/mp4", limits.max_bytes + 1)),
            Err(ErrorCode::QuotaExceeded)
        );
    }
}
