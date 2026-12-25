//! Metering a model call as its answer passes through.
//!
//! [`CallMeter`] owns one call's ledger row and writes it exactly once, when
//! the answer ends, fails, or is dropped because the client went away. What
//! the row says of tokens is read by [`UsageReader`]; an estimate is marked.
//! A call on a ChatGPT plan is metered the same and costs nothing in
//! Nanode's figures (decision 0031).

use std::sync::Arc;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::InFlightGuard;
use super::usage::{BodyKind, Charged, UsageReader};
use super::wire::Wire;
use crate::pricing::PriceTable;
use crate::seams::{ModelCall, PaidBy, ProxyBackend};

/// Who and what a call is for.
pub(super) struct CallInfo {
    pub backend: Arc<dyn ProxyBackend>,
    pub prices: Arc<PriceTable>,
    pub guard: InFlightGuard,
    pub thread_id: Uuid,
    pub user_id: Uuid,
    pub turn_id: Option<Uuid>,
    pub model: String,
    pub started_at: DateTime<Utc>,
    /// The size of the body sent to the provider.
    pub request_bytes: usize,
    /// The request's `max_tokens`.
    pub max_tokens: Option<i64>,
    /// Whose answer it reads.
    pub wire: Wire,
    /// Who pays: a plan's call costs nothing in Nanode's figures.
    pub paid_by: PaidBy,
    /// A plan's call: the nonce its credential was sealed with, to mark
    /// the plan `limited` when the answer ends on its usage limit.
    pub plan_stored: Option<Vec<u8>>,
}

/// One call's ledger row, written once.
pub(super) struct CallMeter {
    inner: Option<Pending>,
}

/// A call whose row is not written yet.
struct Pending {
    call: CallInfo,
    status: u16,
    request_id: Option<String>,
    reader: UsageReader,
    /// The rows of earlier attempts at this call ([`CallMeter::retry`]),
    /// written first.
    earlier: Vec<ModelCall>,
}

impl CallMeter {
    /// A meter whose row is already written (or never will be).
    pub(super) fn done() -> Self {
        Self { inner: None }
    }

    /// A call that has not been answered yet (status 0 until it is).
    pub(super) fn new(call: CallInfo) -> Self {
        Self {
            inner: Some(Pending {
                status: 0,
                request_id: None,
                reader: UsageReader::reading(BodyKind::None, call.wire),
                call,
                earlier: Vec::new(),
            }),
        }
    }

    /// The provider answered.
    pub(super) fn answered(&mut self, status: u16, request_id: Option<String>, kind: BodyKind) {
        if let Some(p) = &mut self.inner {
            p.status = status;
            p.request_id = request_id;
            p.reader = UsageReader::reading(kind, p.call.wire);
        }
    }

    /// How the answer carries usage (`None` before it is answered).
    pub(super) fn kind(&self) -> BodyKind {
        self.inner.as_ref().map_or(BodyKind::None, |p| p.reader.kind())
    }

    /// A chunk of the answer passed to the client.
    pub(super) fn observe(&mut self, chunk: &[u8]) {
        if let Some(p) = &mut self.inner {
            p.reader.observe(chunk);
        }
    }

    /// The plan's end is being dealt with by the caller: do not mark it
    /// again when the row is written.
    pub(super) fn forget_plan(&mut self) {
        if let Some(p) = &mut self.inner {
            p.call.plan_stored = None;
        }
    }

    /// The same call is made again on another credential (a used-up plan's
    /// call on the user's key): keep this attempt's row, written before the
    /// next one's, and meter the next one from nothing. The call counts as
    /// in flight until both are written.
    pub(super) fn retry(&mut self, paid_by: PaidBy, request_bytes: usize, max_tokens: Option<i64>) {
        let Some(p) = &mut self.inner else {
            return;
        };
        let call = row(p);
        p.earlier.push(call);
        p.call.started_at = Utc::now();
        p.status = 0;
        p.request_id = None;
        p.reader = UsageReader::reading(BodyKind::None, p.call.wire);
        p.call.paid_by = paid_by;
        p.call.request_bytes = request_bytes;
        p.call.max_tokens = max_tokens;
        p.call.plan_stored = None;
    }

    /// The same call is sent again on the same credential, changed only so
    /// the provider takes it (the reasoning it refused removed): the refused
    /// attempt cost nothing and leaves no row, so the call is metered once.
    pub(super) fn again(&mut self, request_bytes: usize) {
        let Some(p) = &mut self.inner else {
            return;
        };
        p.status = 0;
        p.request_id = None;
        p.reader = UsageReader::reading(BodyKind::None, p.call.wire);
        p.call.request_bytes = request_bytes;
    }

    /// Write the row now (in the background). Later calls do nothing.
    pub(super) fn finish(&mut self) {
        let Some(mut p) = self.inner.take() else {
            return;
        };
        let call = row(&mut p);
        let used_up = (p.call.paid_by == PaidBy::Plan && p.reader.saw_plan_used_up())
            .then_some(p.call.plan_stored)
            .flatten();
        let backend = p.call.backend;
        let guard = p.call.guard;
        let user_id = p.call.user_id;
        let earlier = p.earlier;
        let record = async move {
            let thread_id = call.thread_id;
            if let Some(stored) = used_up {
                // Found once the answer had begun: too late to go on on the
                // user's key, but the next call does (decision 0033).
                let resets_at = super::plan_limit::bounded(Utc::now(), None);
                backend
                    .plan_used_up(user_id, &nanode_proto::ModelProvider::Openai, &stored, resets_at)
                    .await;
            }
            for call in earlier.into_iter().chain([call]) {
                if let Err(e) = backend.record_model_call(call).await {
                    tracing::warn!(%thread_id, error = %e, "model call not recorded");
                }
            }
            // The call stops counting as in flight only once its rows are written.
            drop(guard);
        };
        match tokio::runtime::Handle::try_current() {
            Ok(rt) => {
                rt.spawn(record);
            }
            Err(_) => tracing::warn!(thread_id = %p.call.thread_id, "model call not recorded: no runtime"),
        }
    }
}

/// The ledger row of the call `p` describes, as it stands.
fn row(p: &mut Pending) -> ModelCall {
    let Charged { usage, estimated } = p.reader.charge(p.call.request_bytes, p.call.max_tokens);
    if estimated {
        tracing::info!(
            thread_id = %p.call.thread_id,
            output_tokens = usage.output_tokens,
            "model call cut short; its usage is estimated"
        );
    }
    ModelCall {
        thread_id: p.call.thread_id,
        user_id: p.call.user_id,
        turn_id: p.call.turn_id,
        cost_usd_micros: match p.call.paid_by {
            PaidBy::Plan => 0,
            PaidBy::UserKey => p.call.prices.cost_of(&p.call.model, &usage),
        },
        model: p.call.model.clone(),
        usage: usage.model_usage(),
        status: p.status,
        provider_request_id: p.request_id.clone(),
        started_at: p.call.started_at,
        finished_at: Utc::now(),
        estimated,
        paid_by: p.call.paid_by,
    }
}

impl Drop for CallMeter {
    fn drop(&mut self) {
        self.finish();
    }
}
