//! Metering a model call as its answer passes through.
//!
//! [`Meter`] owns one call's ledger row and writes it exactly once, when the
//! answer ends, fails, or is dropped because the client went away. What the
//! row says of tokens is read by [`UsageReader`]; an estimate is marked. A
//! call on a ChatGPT plan is metered the same and costs nothing in Nanode's
//! figures (decision 0031).

use std::sync::Arc;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::InFlightGuard;
use super::usage::{BodyKind, Charged, Dialect, UsageReader};
use crate::pricing::PriceTable;
use crate::seams::{ModelCall, PaidBy, ProxyBackend};

/// One call's ledger row, written once.
pub(super) struct Meter {
    inner: Option<Pending>,
}

struct Pending {
    backend: Arc<dyn ProxyBackend>,
    prices: Arc<PriceTable>,
    guard: InFlightGuard,
    thread_id: Uuid,
    user_id: Uuid,
    turn_id: Option<Uuid>,
    model: String,
    started_at: DateTime<Utc>,
    request_bytes: usize,
    max_tokens: Option<i64>,
    status: u16,
    request_id: Option<String>,
    reader: UsageReader,
    dialect: Dialect,
    paid_by: PaidBy,
    plan_stored: Option<Vec<u8>>,
    /// The rows of earlier attempts at this call ([`Meter::retry`]),
    /// written first.
    earlier: Vec<ModelCall>,
}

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
    pub dialect: Dialect,
    /// Who pays: a plan's call costs nothing in Nanode's figures.
    pub paid_by: PaidBy,
    /// A plan's call: the nonce its credential was sealed with, to mark
    /// the plan `limited` when the answer ends on its usage limit.
    pub plan_stored: Option<Vec<u8>>,
}

impl Meter {
    /// A meter whose row is already written (or never will be).
    pub(super) fn done() -> Self {
        Self { inner: None }
    }

    /// A call that has not been answered yet (status 0 until it is).
    pub(super) fn new(info: CallInfo) -> Self {
        Self {
            inner: Some(Pending {
                backend: info.backend,
                prices: info.prices,
                guard: info.guard,
                thread_id: info.thread_id,
                user_id: info.user_id,
                turn_id: info.turn_id,
                model: info.model,
                started_at: info.started_at,
                request_bytes: info.request_bytes,
                max_tokens: info.max_tokens,
                status: 0,
                request_id: None,
                reader: UsageReader::reading(BodyKind::None, info.dialect),
                dialect: info.dialect,
                paid_by: info.paid_by,
                plan_stored: info.plan_stored,
                earlier: Vec::new(),
            }),
        }
    }

    /// The provider answered.
    pub(super) fn answered(&mut self, status: u16, request_id: Option<String>, kind: BodyKind) {
        if let Some(p) = &mut self.inner {
            p.status = status;
            p.request_id = request_id;
            p.reader = UsageReader::reading(kind, p.dialect);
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
            p.plan_stored = None;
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
        p.started_at = Utc::now();
        p.status = 0;
        p.request_id = None;
        p.reader = UsageReader::reading(BodyKind::None, p.dialect);
        p.paid_by = paid_by;
        p.request_bytes = request_bytes;
        p.max_tokens = max_tokens;
        p.plan_stored = None;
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
        p.reader = UsageReader::reading(BodyKind::None, p.dialect);
        p.request_bytes = request_bytes;
    }

    /// Write the row now (in the background). Later calls do nothing.
    pub(super) fn finish(&mut self) {
        let Some(mut p) = self.inner.take() else {
            return;
        };
        let call = row(&mut p);
        let used_up = (p.paid_by == PaidBy::Plan && p.reader.saw_plan_used_up())
            .then_some(p.plan_stored)
            .flatten();
        let backend = p.backend;
        let guard = p.guard;
        let user_id = p.user_id;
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
            Err(_) => tracing::warn!(thread_id = %p.thread_id, "model call not recorded: no runtime"),
        }
    }
}

/// The ledger row of the call `p` describes, as it stands.
fn row(p: &mut Pending) -> ModelCall {
    let Charged { usage, estimated } = p.reader.charge(p.request_bytes, p.max_tokens);
    if estimated {
        tracing::info!(
            thread_id = %p.thread_id,
            output_tokens = usage.output_tokens,
            "model call cut short; its usage is estimated"
        );
    }
    ModelCall {
        thread_id: p.thread_id,
        user_id: p.user_id,
        turn_id: p.turn_id,
        cost_usd_micros: match p.paid_by {
            PaidBy::Plan => 0,
            PaidBy::UserKey => p.prices.cost_of(&p.model, &usage),
        },
        model: p.model.clone(),
        usage: usage.model_usage(),
        status: p.status,
        provider_request_id: p.request_id.clone(),
        started_at: p.started_at,
        finished_at: Utc::now(),
        estimated,
        paid_by: p.paid_by,
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        self.finish();
    }
}
