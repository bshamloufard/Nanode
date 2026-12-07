//! What a client can ask of a thread: send a message, abort the open turn,
//! decide an approval (each shared by the HTTP API and the client socket),
//! and pause the machine.

use nanode_proto::ErrorCode;
use nanode_proto::client::MAX_MESSAGE_TEXT_BYTES;
use nanode_proto::common::{
    AbortReason, ApprovalDecision, MessageMode, ThreadState, ThreadStateReason, is_valid_opaque_id,
};
use nanode_proto::daemon::{Abort, ApprovalResolution};
use uuid::Uuid;

use crate::core::Core;
use crate::error::{ApiError, ApiResult};
use crate::hub::DaemonCmd;
use crate::store::{DecideOutcome, MessageOutcome, ThreadRow};

/// Check a message before it is stored.
pub fn check_message(client_msg_id: &str, text: &str) -> ApiResult<()> {
    if !is_valid_opaque_id(client_msg_id) {
        return Err(ApiError::invalid(
            "client_msg_id must be 1 to 64 ASCII characters.",
        ));
    }
    if text.len() > MAX_MESSAGE_TEXT_BYTES {
        return Err(ApiError::new(
            ErrorCode::PayloadTooLarge,
            "A message is at most 128 KiB.",
        ));
    }
    Ok(())
}

/// The thread if the user owns it and it is not being deleted.
pub async fn writable_thread(core: &Core, user_id: Uuid, thread_id: Uuid) -> ApiResult<ThreadRow> {
    let thread = core
        .store
        .user_thread(user_id, thread_id)
        .await?
        .ok_or_else(ApiError::thread_not_found)?;
    if thread.state() == ThreadState::Deleting {
        return Err(ApiError::thread_deleting());
    }
    Ok(thread)
}

/// Wake the thread in the background if it is asleep and has inputs waiting.
pub fn wake_if_asleep(core: &Core, thread: &ThreadRow, reason: ThreadStateReason) {
    if matches!(
        thread.state(),
        ThreadState::Cold | ThreadState::Warm | ThreadState::Failed
    ) {
        core.wake_soon(thread.id, reason);
    }
}

/// Accept a message: stored, acknowledged, then delivered when the thread is
/// active. A repeat of a `client_msg_id` returns the original `seq`.
pub async fn send_message(
    core: &Core,
    user_id: Uuid,
    thread_id: Uuid,
    client_msg_id: &str,
    text: &str,
    mode: MessageMode,
) -> ApiResult<i64> {
    check_message(client_msg_id, text)?;
    let (id, body) = (client_msg_id.to_owned(), text.to_owned());
    let outcome = core
        .commit(thread_id, move |store| async move {
            let outcome = store
                .append_message(user_id, thread_id, &id, &body, &mode)
                .await?;
            let committed = match &outcome {
                MessageOutcome::Appended { committed, .. } => committed.clone(),
                _ => Default::default(),
            };
            Ok((outcome, committed))
        })
        .await?;
    match outcome {
        MessageOutcome::Appended { seq, committed } => {
            if let Some(thread) = &committed.thread {
                wake_if_asleep(core, thread, ThreadStateReason::UserMessage);
            }
            Ok(seq)
        }
        MessageOutcome::Repeat { seq } => Ok(seq),
        MessageOutcome::NotFound => Err(ApiError::thread_not_found()),
        MessageOutcome::Deleting => Err(ApiError::thread_deleting()),
    }
}

/// Abort the open turn, if any. The abort goes to the daemon now, and is
/// kept for the next `welcome` in case the daemon is away.
pub async fn abort(core: &Core, user_id: Uuid, thread_id: Uuid) -> ApiResult<()> {
    let thread = writable_thread(core, user_id, thread_id).await?;
    if thread.open_turn_id.is_none() {
        return Ok(());
    }
    send_abort(core, &thread, AbortReason::User).await?;
    Ok(())
}

/// Pause the thread's machine now, by the same path as an idle pause: the
/// capsule is written first, so nothing is lost. Nothing to do for a
/// thread with no machine running. Refused while a turn runs or an input
/// waits for one, and while the machine is still starting.
pub async fn pause(core: &Core, user_id: Uuid, thread_id: Uuid) -> ApiResult<()> {
    let thread = writable_thread(core, user_id, thread_id).await?;
    if !pausable(&thread)? || core.pause_now(thread_id).await? {
        return Ok(());
    }
    // It changed since it was read: answer for what it is now.
    let now = writable_thread(core, user_id, thread_id).await?;
    if pausable(&now)? {
        return Err(still_starting());
    }
    Ok(())
}

/// Start the thread's paused machine now, as a message would but without
/// one: the user asked to see it. Answers at once; the thread's states
/// follow on its events. A pausing thread is woken once the pause ends.
/// Nothing to do for a thread whose machine runs or is starting; a
/// `failed` thread is tried again by its next message, not by this.
pub async fn wake(core: &Core, user_id: Uuid, thread_id: Uuid) -> ApiResult<()> {
    let thread = writable_thread(core, user_id, thread_id).await?;
    match thread.state() {
        ThreadState::Cold | ThreadState::Warm => core.wake_soon(thread_id, ThreadStateReason::UserWake),
        // Woken once the pause it is in has ended.
        ThreadState::Pausing => {
            let core = core.clone();
            tokio::spawn(async move { wake_after_pause(&core, thread_id).await });
        }
        _ => {}
    }
    Ok(())
}

/// How long a wake asked during a pause waits for it to end.
const WAKE_AFTER_PAUSE_WAIT: std::time::Duration = std::time::Duration::from_secs(180);

async fn wake_after_pause(core: &Core, thread_id: Uuid) {
    let deadline = tokio::time::Instant::now() + WAKE_AFTER_PAUSE_WAIT;
    while tokio::time::Instant::now() < deadline {
        tokio::select! {
            () = tokio::time::sleep(std::time::Duration::from_millis(500)) => {}
            () = core.shutdown.cancelled() => return,
        }
        match core.store.thread(thread_id).await {
            Ok(Some(t)) if t.state() == ThreadState::Pausing => {}
            Ok(Some(t)) if matches!(t.state(), ThreadState::Cold | ThreadState::Warm) => {
                return core.wake_soon(thread_id, ThreadStateReason::UserWake);
            }
            Ok(_) => return,
            Err(e) => {
                tracing::warn!(%thread_id, error = %e, "a wake after a pause could not read the thread")
            }
        }
    }
}

/// Whether the user's pause moves `thread`: `false` when no machine of it
/// runs to pause (`pausing` already, asleep, or `failed`, whose machine is
/// destroyed or kept paused).
fn pausable(thread: &ThreadRow) -> ApiResult<bool> {
    match thread.state() {
        ThreadState::Active if thread.open_turn_id.is_some() || thread.has_pending_inputs() => {
            Err(ApiError::new(
                ErrorCode::TurnOpen,
                "A turn is running. Stop it first, then pause.",
            ))
        }
        ThreadState::Active if thread.restore_n.is_some() => Err(still_starting()),
        ThreadState::Active => Ok(true),
        ThreadState::Pausing
        | ThreadState::Warm
        | ThreadState::Archiving
        | ThreadState::Cold
        | ThreadState::Failed => Ok(false),
        _ => Err(still_starting()),
    }
}

fn still_starting() -> ApiError {
    ApiError::new(
        ErrorCode::ThreadNotActive,
        "The thread's machine is still starting; pause it once it runs.",
    )
}

/// Ask the daemon to stop the turn that was open in `thread` with `reason`.
/// Under the thread's lock: if that turn has closed since `thread` was
/// read, nothing is done, so a late abort never reaches a later turn. The
/// abort clock (`abort_requested_at`) starts only when the abort reaches a
/// connected daemon; otherwise it starts when a `welcome` carries it.
pub async fn send_abort(core: &Core, thread: &ThreadRow, reason: AbortReason) -> ApiResult<()> {
    let Some(turn) = thread.open_turn_id else {
        return Ok(());
    };
    let (thread_id, hub) = (thread.id, core.hub.clone());
    core.commit(thread_id, move |store| async move {
        let Some(now) = store.thread(thread_id).await? else {
            return Ok(((), Default::default()));
        };
        if now.open_turn_id != Some(turn) {
            return Ok(((), Default::default()));
        }
        let abort = Abort {
            reason,
            through_input_seq: now.last_input_seq,
        };
        // The daemon's turn.completed waits for this lock, so the row is
        // written before the turn can close.
        let delivered = hub.to_daemon(thread_id, DaemonCmd::Abort(abort.clone()));
        store
            .set_pending_abort(thread_id, turn, &abort, delivered)
            .await?;
        Ok(((), Default::default()))
    })
    .await?;
    Ok(())
}

/// A decision on an approval from the user.
pub async fn decide(
    core: &Core,
    user_id: Uuid,
    thread_id: Uuid,
    approval_id: Uuid,
    decision: ApprovalDecision,
) -> ApiResult<()> {
    if !matches!(decision, ApprovalDecision::Approved | ApprovalDecision::Denied) {
        return Err(ApiError::invalid("decision must be approved or denied."));
    }
    writable_thread(core, user_id, thread_id).await?;
    let d = decision.clone();
    let outcome = core
        .commit(thread_id, move |store| async move {
            let outcome = store.decide_approval(thread_id, approval_id, &d).await?;
            let committed = match &outcome {
                DecideOutcome::Resolved(c) => c.clone(),
                _ => Default::default(),
            };
            Ok((outcome, committed))
        })
        .await?;
    match outcome {
        DecideOutcome::Resolved(_) => {
            core.hub.to_daemon(
                thread_id,
                DaemonCmd::Approval(ApprovalResolution {
                    approval_id,
                    decision,
                }),
            );
            Ok(())
        }
        DecideOutcome::Same => Ok(()),
        DecideOutcome::Conflict => Err(ApiError::new(
            ErrorCode::ApprovalAlreadyResolved,
            "The approval already has another decision.",
        )),
        DecideOutcome::NotFound => Err(ApiError::new(ErrorCode::ApprovalNotFound, "No such approval.")),
    }
}
