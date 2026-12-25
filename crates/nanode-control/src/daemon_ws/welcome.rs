//! The start of a connection: the `welcome` with its tokens, limits and
//! restore, then the inputs the daemon has not had (daemon-protocol.md,
//! Connection).

use chrono::Utc;
use nanode_proto::common::ThreadState;
use nanode_proto::daemon::{
    Abort, ApprovalResolution, ConfigChange, ControlToDaemon, DaemonConfig, Hello, Input, InputKind,
    RestoreDone, Tokens, Welcome, close,
};
use nanode_proto::events::{TriggerReceived, TriggerSource};
use nanode_proto::{ErrorCode, Event, EventData, PROTOCOL_VERSION, Secret};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::{Close, Session, Sink, send};
use crate::capsule::{CapsuleError, CapsuleThread};
use crate::store::{NewEvent, ThreadRow};
use crate::tokens::TokenKind;

/// The text of the recovery trigger (daemon-protocol.md, Liveness).
const RECOVERY_TEXT: &str = "Your last run was interrupted before it finished. Check the state of the \
workspace (files, running processes, git status) before you continue.";

impl Session {
    pub(super) fn fresh_tokens(&self) -> Tokens {
        let now = Utc::now();
        let (proxy, _) = self.core.signer.mint(
            TokenKind::Proxy,
            self.thread_id,
            self.user_id,
            self.generation,
            now,
        );
        let (git, _) =
            self.core
                .signer
                .mint(TokenKind::Git, self.thread_id, self.user_id, self.generation, now);
        Tokens {
            proxy_token: Secret::new(proxy),
            git_token: Secret::new(git),
        }
    }

    /// Build `welcome`: the new-`boot_id` rule, the closed turn, decisions
    /// made while away, a pending abort, fresh tokens.
    pub(super) async fn welcome(&mut self, hello: &Hello) -> Result<Welcome, Close> {
        let core = self.core.clone();
        let thread_id = self.thread_id;
        let mut thread = core
            .store
            .thread(thread_id)
            .await?
            .ok_or(Close(close::NOT_RUNNING, "no such thread"))?;
        if thread.daemon_boot_id != Some(hello.boot_id) {
            if let Some(turn) = thread.open_turn_id {
                core.close_turn(
                    thread_id,
                    turn,
                    ErrorCode::DaemonRestarted,
                    "The sandbox's daemon restarted during the turn.",
                )
                .await?;
            }
            core.store.set_daemon_boot(thread_id, hello.boot_id).await?;
            thread = core
                .store
                .thread(thread_id)
                .await?
                .ok_or(Close(close::NOT_RUNNING, "no such thread"))?;
        }
        if thread.generation != self.generation || !thread.state().admits_daemon() {
            return Err(Close(close::STALE_GENERATION, "stale generation"));
        }
        let restore = self.restore_for(&thread).await?;
        if let Some(jti) = self.boot_jti.take()
            && !core.store.use_boot_token(thread_id, self.generation, jti).await?
        {
            return Err(Close(close::UNAUTHORIZED, "boot token used"));
        }
        self.hold = self.restoring || thread.state() == ThreadState::Pausing;
        self.acked = thread.acked_event_n;
        let closed_turn_id = match hello.turn_id {
            Some(turn)
                if thread.open_turn_id != Some(turn) && core.store.turn_in_log(thread_id, turn).await? =>
            {
                Some(turn)
            }
            _ => None,
        };
        let resolved_approvals = core
            .store
            .resolved_decisions(thread_id, &hello.open_approvals)
            .await?
            .into_iter()
            .map(|(approval_id, decision)| ApprovalResolution {
                approval_id,
                decision,
            })
            .collect();
        let abort = match (&thread.pending_abort, thread.open_turn_id) {
            (Some(value), Some(_)) => serde_json::from_value::<Abort>(value.clone()).ok(),
            _ => None,
        };
        self.welcome_abort = abort.is_some();
        if abort.is_some() {
            // The abort clock runs from delivery, not from the request.
            core.store.abort_delivered(thread_id).await?;
        }
        let now = Utc::now();
        let (session_token, session) =
            core.signer
                .mint(TokenKind::Session, thread_id, self.user_id, self.generation, now);
        core.store
            .session_issued(thread_id, self.generation, session.jti)
            .await?;
        self.unconfirmed_session = Some(session.jti);
        let tokens = self.fresh_tokens();
        let harness = thread.harness();
        // A thread is told only of the models its harness runs (decision
        // 0032); its own model is declared whatever its provider.
        let offered = |m: &str| core.config.harness(m) == harness;
        Ok(Welcome {
            protocol: PROTOCOL_VERSION,
            thread_id,
            session_token: Secret::new(session_token),
            proxy_token: tokens.proxy_token,
            git_token: tokens.git_token,
            acked_event_n: self.acked,
            closed_turn_id,
            resolved_approvals,
            abort,
            config: DaemonConfig {
                model: self.told_model.insert(thread.model.clone()).clone(),
                models: core
                    .config
                    .models()
                    .filter(|(m, _)| offered(m))
                    .map(|(m, _)| m.to_owned())
                    .collect(),
                model_providers: core
                    .config
                    .models()
                    .filter(|(m, p)| offered(m) && *p != nanode_proto::ModelProvider::Anthropic)
                    .map(|(m, p)| (m.to_owned(), p))
                    .collect(),
                repo: thread.repo(),
                limits: self.limits(),
                git_user: core.tunables.git_user.clone(),
                git_proxy_url: core.config.git_proxy_url(),
                harness,
            },
            restore,
        })
    }

    /// `welcome.config.limits`: the caps the control plane enforces, and the
    /// segment length that says it knows a session log in segments
    /// (daemon-protocol.md, `welcome`).
    fn limits(&self) -> Map<String, Value> {
        let caps = &self.core.tunables.capsule;
        let mut limits = Map::new();
        limits.insert("capsule_blob_cap".to_owned(), caps.blob_max_bytes.into());
        limits.insert("capsule_total_cap".to_owned(), caps.capsule_max_bytes.into());
        limits.insert(
            "capsule_session_segment".to_owned(),
            caps.session_segment_bytes.into(),
        );
        limits
    }

    /// The capsule to restore, when the thread is `waking` with a restore
    /// pending. Every welcome on that generation carries it, whatever the
    /// hello's `start`: a daemon that reconnects in the middle of the
    /// restore, or after finishing it while the link was down, answers from
    /// the restore it has (daemon-protocol.md, `welcome`).
    async fn restore_for(
        &mut self,
        thread: &ThreadRow,
    ) -> Result<Option<nanode_proto::daemon::Restore>, Close> {
        let Some(n) = thread.restore_n.filter(|_| thread.state() == ThreadState::Waking) else {
            return Ok(None);
        };
        self.restoring = true;
        let ct = CapsuleThread {
            thread_id: self.thread_id,
            user_id: self.user_id,
            generation: self.generation,
        };
        match self.core.capsules.restore_plan(ct, Some(n)).await {
            Ok(plan) => {
                self.core
                    .store
                    .set_restore_fallback(self.thread_id, self.generation, plan.fallback_n)
                    .await?;
                Ok(Some(plan.restore))
            }
            Err(CapsuleError::NoCapsule) => {
                tracing::warn!(thread_id = %self.thread_id, n, "no capsule to restore; starting fresh");
                self.core
                    .store
                    .drop_restore(self.thread_id, self.generation)
                    .await?;
                self.restoring = false;
                Ok(None)
            }
            Err(e) => {
                tracing::warn!(thread_id = %self.thread_id, error = %e, "restore plan unavailable");
                Err(Close(1011, "restore plan unavailable"))
            }
        }
    }

    /// Send every input above what this connection sent (the daemon's mark
    /// to begin with), except those the log already gave an outcome: after
    /// a restore the mark can be below inputs a lost machine settled.
    pub(super) async fn send_inputs(&mut self, sink: &mut Sink) -> Result<(), Close> {
        let events = self
            .core
            .store
            .inputs_after(self.thread_id, self.last_input_sent)
            .await?;
        let seqs: Vec<i64> = events.iter().map(|e| e.seq).collect();
        let settled = self.core.store.inputs_settled(self.thread_id, &seqs).await?;
        for event in events {
            if settled.contains(&event.seq) {
                self.last_input_sent = self.last_input_sent.max(event.seq);
                continue;
            }
            self.send_input(sink, &event).await?;
        }
        Ok(())
    }

    /// Stop holding inputs back: send them, and make the thread `active`
    /// if the harness runs.
    pub(super) async fn release(&mut self, sink: &mut Sink) -> Result<(), Close> {
        self.hold = false;
        self.active = false;
        self.send_inputs(sink).await?;
        if self.harness_running {
            self.activate().await?;
        }
        Ok(())
    }

    /// `waking -> active` for this connection's generation. A thread woken
    /// to write a capsule starts pausing at once.
    pub(super) async fn activate(&mut self) -> Result<(), Close> {
        let core = self.core.clone();
        let (thread_id, generation) = (self.thread_id, self.generation);
        let activated = core
            .commit(thread_id, move |store| async move {
                store.activate(thread_id, generation).await
            })
            .await?;
        self.active = true;
        if let Some(c) = activated {
            tracing::info!(%thread_id, "thread active");
            if c.thread.and_then(|t| t.woken_for).as_deref() == Some("capsule_stale") {
                core.pause_soon(thread_id);
            }
        }
        Ok(())
    }

    /// `restore.done`: on success the thread's mark is the restored one and
    /// the held inputs above it go out; on failure the machine is replaced
    /// by one restoring the older capsule, or the thread fails.
    pub(super) async fn on_restore_done(&mut self, sink: &mut Sink, done: RestoreDone) -> Result<(), Close> {
        if !self.restoring {
            tracing::debug!(thread_id = %self.thread_id, "restore.done with no restore pending");
            return Ok(());
        }
        let core = self.core.clone();
        let (thread_id, generation) = (self.thread_id, self.generation);
        if !done.ok {
            tracing::warn!(%thread_id, n = done.capsule_n, code = ?done.error.as_ref().map(|e| e.code.as_str()), "restore failed");
            self.restoring = false;
            core.in_background(
                thread_id,
                "handling a failed restore failed",
                move |core| async move { core.restore_failed(thread_id, generation).await },
            );
            return Ok(());
        }
        let mark = done.last_input_seq;
        let restored = core
            .commit(thread_id, move |store| async move {
                store.restore_done(thread_id, generation, &done).await
            })
            .await?;
        if restored.is_none() {
            return Err(Close(close::STALE_GENERATION, "stale generation"));
        }
        tracing::info!(%thread_id, mark, "capsule restored");
        self.restoring = false;
        self.last_input_sent = mark;
        self.last_mark = Some(mark);
        self.release(sink).await
    }

    /// Open items for repair deltas, and the recovery trigger once per
    /// closed turn.
    pub(super) async fn after_welcome(&mut self) -> Result<(), Close> {
        let core = self.core.clone();
        let thread_id = self.thread_id;
        if let Some(thread) = core.store.thread(thread_id).await?
            && let Some(turn) = thread.open_turn_id
        {
            let items = core.store.open_items(thread_id, turn).await?;
            core.hub.restore_open_items(thread_id, &items);
        }
        if core.store.take_recovery_turn(thread_id).await?.is_some() {
            let data = EventData::TriggerReceived(TriggerReceived {
                trigger_id: format!("recovery-{}", Uuid::now_v7()),
                source: TriggerSource::Recovery,
                text: RECOVERY_TEXT.to_owned(),
                summary: "Last run interrupted".to_owned(),
                reference: Map::new(),
            });
            core.commit(thread_id, move |store| async move {
                store
                    .append_control(thread_id, &[NewEvent::control(None, &data)?])
                    .await
            })
            .await?;
        }
        Ok(())
    }

    pub(super) async fn send_input(&mut self, sink: &mut Sink, event: &Event) -> Result<(), Close> {
        if event.seq <= self.last_input_sent {
            return Ok(());
        }
        let input = match event.parse() {
            Ok(EventData::MessageUser(m)) => Input {
                seq: event.seq,
                kind: InputKind::Message,
                mode: m.mode,
                text: m.text,
                source: None,
            },
            Ok(EventData::TriggerReceived(t)) => Input {
                seq: event.seq,
                kind: InputKind::Trigger,
                mode: nanode_proto::common::MessageMode::Queue,
                text: t.text,
                source: Some(t.source),
            },
            _ => return Ok(()),
        };
        self.tell_model(sink).await?;
        self.last_input_sent = event.seq;
        send(sink, &ControlToDaemon::Input(input)).await
    }

    /// Before an input: `config` when the thread's model is not the one
    /// this connection last gave the daemon. The model changes only while
    /// the thread is idle, so a change made before this input was accepted
    /// is read here, and none can be made while it is owed a turn.
    async fn tell_model(&mut self, sink: &mut Sink) -> Result<(), Close> {
        let Some(model) = self.core.store.thread_model(self.thread_id).await? else {
            return Ok(());
        };
        if self.told_model.as_ref() == Some(&model) {
            return Ok(());
        }
        tracing::info!(thread_id = %self.thread_id, %model, "the thread's model changed; telling the daemon");
        self.told_model = Some(model.clone());
        send(sink, &ControlToDaemon::Config(ConfigChange { model })).await
    }
}
