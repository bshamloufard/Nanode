//! Turns: the one an input starts, and its end.

use nanode_proto::MessageMode;
use nanode_proto::daemon::DaemonEvent;
use serde_json::json;
use uuid::Uuid;

use super::Cp;

impl Cp {
    /// The first turn, once it has started.
    pub async fn first_turn(&self) -> Uuid {
        let started = self.wait_event("turn.started", |_| true).await;
        started.turn_id.expect("turn.started names its turn")
    }

    /// The turn that input `seq` alone started, once it has.
    pub async fn turn_of(&self, seq: i64) -> Uuid {
        let started = self
            .wait_event("turn.started", |e| e.data["input_seqs"] == json!([seq]))
            .await;
        started.turn_id.expect("turn.started names its turn")
    }

    /// The end of `turn`.
    pub async fn completed(&self, turn: Uuid) -> DaemonEvent {
        self.wait_event("turn.completed", |e| e.turn_id == Some(turn))
            .await
    }

    /// The agent's `bash` calls that have ended, in order.
    pub fn bash_calls(&self) -> Vec<DaemonEvent> {
        let mut ended = self.events_of("item.completed");
        ended.retain(|e| e.data["item"]["tool"] == "bash");
        ended
    }

    /// Runs `text` as input `seq`, in a turn of its own, to the turn's end.
    pub async fn run_input(&self, seq: i64, text: &str) -> DaemonEvent {
        self.input(seq, MessageMode::Queue, text);
        self.completed(self.turn_of(seq).await).await
    }
}
