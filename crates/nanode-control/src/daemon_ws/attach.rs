//! Terminals over a daemon's connection: the answers to `term.open`, and the
//! output frames routed to who watches them.

use nanode_proto::ErrorCode;
use nanode_proto::common::ErrorInfo;
use nanode_proto::daemon::{ControlCall, DaemonFrame, Response, TermDetach, TermOpenResult};
use nanode_proto::frame::FrameKind;

use super::{Close, Session, Sink};

pub(super) type TermOpenReply = tokio::sync::oneshot::Sender<Result<(), ErrorInfo>>;

impl Session {
    /// A terminal output frame: relayed to its channel without reading
    /// its bytes. Anything else is dropped.
    pub(super) fn on_binary(&mut self, frame: bytes::Bytes) {
        match crate::terminals::daemon_header(&frame) {
            Some((kind, number)) if kind == FrameKind::Output as u8 => {
                self.route_output(number, frame.slice(DaemonFrame::HEADER_LEN..));
            }
            _ => self.core.terminals.count_dropped(),
        }
    }

    /// Some `term.open` is being answered for someone still waiting.
    fn awaiting_attach(&self) -> bool {
        self.attaching.values().any(|(_, reply)| !reply.is_closed())
    }

    fn route_output(&mut self, number: u32, data: bytes::Bytes) {
        let relay = &self.core.terminals;
        match relay.output(self.thread_id, self.conn, number, &data) {
            crate::terminals::Output::Sent { touch } => {
                if let Some(user_id) = touch {
                    let (core, thread_id) = (self.core.clone(), self.thread_id);
                    tokio::spawn(async move {
                        if let Err(e) = core.touch_used(user_id, thread_id).await {
                            tracing::debug!(%thread_id, error = %e, "recording terminal use failed");
                        }
                    });
                }
            }
            crate::terminals::Output::NoRoute
                if self.awaiting_attach()
                    && self.early_bytes + data.len() <= crate::terminals::EARLY_OUTPUT_BYTES =>
            {
                // Possibly an attach's scrollback sent before its answer.
                self.early_bytes += data.len();
                self.early.push_back((number, data));
            }
            crate::terminals::Output::NoRoute => relay.count_dropped(),
        }
    }

    /// The daemon's answer to a client's `term.open`: the relay gives the
    /// attach a channel and queues `term.attached` before any output for
    /// it; an attach nobody can take is detached at once.
    pub(super) async fn on_attach_answer(
        &mut self,
        sink: &mut Sink,
        res: Response,
        ticket: u64,
        reply: TermOpenReply,
    ) -> Result<(), Close> {
        let outcome = if res.ok {
            match res.result_as::<TermOpenResult>() {
                Ok(result) => match self
                    .core
                    .terminals
                    .attached(ticket, self.thread_id, self.conn, &result)
                {
                    Ok(_) => {
                        let held = std::mem::take(&mut self.early);
                        self.early_bytes = 0;
                        for (number, data) in held {
                            if number == result.number {
                                self.route_output(number, data);
                            } else {
                                self.early_bytes += data.len();
                                self.early.push_back((number, data));
                            }
                        }
                        Ok(())
                    }
                    Err(orphan) => {
                        tracing::debug!(thread_id = %self.thread_id, ?orphan, "attach not taken; detaching");
                        if orphan != crate::terminals::Orphan::NumberInUse {
                            let call = ControlCall::TermDetach(TermDetach {
                                number: result.number,
                            });
                            self.notify(sink, call).await?;
                        }
                        if orphan == crate::terminals::Orphan::StaleConnection {
                            // As if this connection had ended unanswered: a
                            // named terminal is asked of the newer one.
                            drop(reply);
                            self.drop_early_unless_awaiting();
                            return Ok(());
                        }
                        Err(ErrorInfo::new(
                            ErrorCode::Unavailable,
                            "The attach was not taken.",
                        ))
                    }
                },
                Err(_) => {
                    tracing::warn!(thread_id = %self.thread_id, "malformed term.open result");
                    self.core.terminals.give_up(ticket);
                    Err(ErrorInfo::new(ErrorCode::Unavailable, "Malformed answer."))
                }
            }
        } else {
            self.core.terminals.give_up(ticket);
            Err(res
                .error
                .unwrap_or_else(|| ErrorInfo::new(ErrorCode::Internal, "No error given.")))
        };
        let _ = reply.send(outcome);
        self.drop_early_unless_awaiting();
        Ok(())
    }

    /// Output held for an attach is dropped once no attach is awaited.
    fn drop_early_unless_awaiting(&mut self) {
        if !self.awaiting_attach() {
            for _ in self.early.drain(..) {
                self.core.terminals.count_dropped();
            }
            self.early_bytes = 0;
        }
    }
}
