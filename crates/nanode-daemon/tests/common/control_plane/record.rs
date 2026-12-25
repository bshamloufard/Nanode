//! What the control plane received, and the waits for it.

use std::time::Duration;

use nanode_proto::daemon::{
    DaemonDelta, DaemonEvent, DaemonRequest, HarnessStatus, Hello, Response as Res, Status,
};
use tokio::time::Instant;
use uuid::Uuid;

use super::{Cp, lock};
use crate::common::events::unique;
use crate::common::model::ModelRequest;
use crate::common::wait::DEADLINE;

impl Cp {
    pub fn connections(&self) -> usize {
        lock(&self.inner).connections
    }

    pub fn hellos(&self) -> Vec<Hello> {
        lock(&self.inner).hellos.clone()
    }

    pub fn events(&self) -> Vec<DaemonEvent> {
        lock(&self.inner).events.iter().map(|(_, e)| e.clone()).collect()
    }

    pub fn events_on(&self, connection: usize) -> Vec<DaemonEvent> {
        lock(&self.inner)
            .events
            .iter()
            .filter(|(c, _)| *c == connection)
            .map(|(_, e)| e.clone())
            .collect()
    }

    /// The events of `event_type`, each once.
    pub fn events_of(&self, event_type: &str) -> Vec<DaemonEvent> {
        let mut events = unique(self.events());
        events.retain(|e| e.event_type == event_type);
        events
    }

    /// The events the control plane acknowledged, each once, in order.
    pub fn taken(&self) -> Vec<DaemonEvent> {
        lock(&self.inner).taken.clone()
    }

    pub fn deltas(&self) -> Vec<DaemonDelta> {
        lock(&self.inner).deltas.iter().map(|(_, d)| d.clone()).collect()
    }

    pub fn deltas_on(&self, connection: usize) -> Vec<DaemonDelta> {
        lock(&self.inner)
            .deltas
            .iter()
            .filter(|(c, _)| *c == connection)
            .map(|(_, d)| d.clone())
            .collect()
    }

    pub fn statuses(&self) -> Vec<Status> {
        lock(&self.inner)
            .statuses
            .iter()
            .map(|(_, s)| s.clone())
            .collect()
    }

    pub fn statuses_on(&self, connection: usize) -> Vec<Status> {
        lock(&self.inner)
            .statuses
            .iter()
            .filter(|(c, _)| *c == connection)
            .map(|(_, s)| s.clone())
            .collect()
    }

    pub fn requests(&self) -> Vec<DaemonRequest> {
        lock(&self.inner).requests.clone()
    }

    pub fn responses(&self) -> Vec<Res> {
        lock(&self.inner).responses.clone()
    }

    pub fn unparsed(&self) -> Vec<String> {
        lock(&self.inner).unparsed.clone()
    }

    pub fn model_requests(&self) -> Vec<ModelRequest> {
        lock(&self.inner).model_requests.clone()
    }

    /// The approval id the control plane gave a request's key.
    pub fn approval_id(&self, req: &DaemonRequest) -> Uuid {
        lock(&self.inner).approval_ids[&req.key]
    }

    pub fn git_auth(&self) -> Vec<Option<String>> {
        lock(&self.inner).git_auth.clone()
    }

    /// Waits until `f` gives `Some`.
    pub async fn wait<T>(&self, what: &str, mut f: impl FnMut(&Cp) -> Option<T>) -> T {
        let until = Instant::now() + DEADLINE;
        loop {
            if let Some(v) = f(self) {
                return v;
            }
            if Instant::now() > until {
                panic!("timed out waiting for {what}");
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// The first event of `event_type` (after `skip` of them) whose data
    /// matches `pred`.
    pub async fn wait_event(&self, event_type: &str, pred: impl Fn(&DaemonEvent) -> bool) -> DaemonEvent {
        self.wait(&format!("a {event_type} event"), |cp| {
            cp.events()
                .into_iter()
                .find(|e| e.event_type == event_type && pred(e))
        })
        .await
    }

    /// The `n`-th (from 0) `event_type` event, distinct by `n`.
    pub async fn wait_nth(&self, event_type: &str, nth: usize) -> DaemonEvent {
        self.wait(&format!("{event_type} #{nth}"), |cp| {
            unique(cp.events())
                .into_iter()
                .filter(|e| e.event_type == event_type)
                .nth(nth)
        })
        .await
    }

    pub async fn wait_status(&self, pred: impl Fn(&Status) -> bool) -> Status {
        self.wait("a status", |cp| cp.statuses().into_iter().rev().find(|s| pred(s)))
            .await
    }

    /// Waits until a status says the harness runs.
    pub async fn wait_running(&self) {
        self.wait_status(|s| s.harness == HarnessStatus::Running).await;
    }

    /// Waits for the daemon's connection of this number, counted from 1.
    pub async fn wait_connection(&self, connection: usize) {
        self.wait(&format!("connection {connection}"), |cp| {
            (cp.connections() >= connection).then_some(())
        })
        .await;
    }

    /// [`Cp::wait_running`], for the daemon on this connection.
    pub async fn wait_running_on(&self, connection: usize) {
        self.wait(&format!("the harness to run on connection {connection}"), |cp| {
            cp.statuses_on(connection)
                .iter()
                .any(|s| s.harness == HarnessStatus::Running)
                .then_some(())
        })
        .await;
    }

    pub async fn wait_request(&self, method: &str, nth: usize) -> DaemonRequest {
        self.wait(&format!("{method} request #{nth}"), |cp| {
            cp.requests()
                .into_iter()
                .filter(|r| r.call.tag() == method)
                .nth(nth)
        })
        .await
    }

    /// The `capsule.write` answers, by request id.
    pub fn response_to(&self, id: u64) -> Option<Res> {
        lock(&self.inner).responses.iter().find(|r| r.id == id).cloned()
    }

    /// Waits for the answer to request `id`.
    pub async fn wait_response(&self, id: u64) -> Res {
        self.wait(&format!("the answer to request {id}"), |cp| cp.response_to(id))
            .await
    }
}
