//! What an activity is told: a [`LiveNews`] cut to the size a push may
//! have, and sealed so that only the phone it is for can open it.

use std::cmp::Reverse;

use aws_lc_rs::aead::{AES_256_GCM, Aad, RandomizedNonceKey};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::{DateTime, Utc};
use nanode_proto::client::{LIVE_NEWS_SEAL_CONTEXT, LiveNews, LivePhase, LiveThread};
use nanode_proto::events::{Item, ItemDetail, ToolCall};
use nanode_proto::text::{cut_marked, cut_strings, cut_to_bytes, tail_bytes};
use serde_json::{Map, Value};

use crate::push::{ALERT_TITLE, PushKind};
use crate::secrets::KEY_BYTES;

/// The threads an activity shows.
const SHOWN: usize = 3;

/// The most the news may be as JSON. Sealed and in base64 it is a third
/// longer, the rest of the payload takes some 300 bytes, and Apple takes
/// 4096 in all.
const MAX_NEWS_BYTES: usize = 2_700;

/// How much of a text is kept.
struct Cut {
    /// Of a name, a command, what was asked or said.
    text: usize,
    /// Of the end of a call's output, where tools put their summary.
    output: usize,
    /// The fields of a call's input or an approval's details.
    fields: usize,
    /// Whether their values are kept.
    values: bool,
}

/// Tried in order until the news fits. The phone shows two lines of some 30
/// characters of any of these, so the second still says all there is room
/// for. The last is for texts of control characters, six bytes each in JSON.
const CUTS: [Cut; 4] = [
    Cut {
        text: 240,
        output: 600,
        fields: 8,
        values: true,
    },
    Cut {
        text: 120,
        output: 100,
        fields: 8,
        values: true,
    },
    Cut {
        text: 120,
        output: 100,
        fields: 2,
        values: false,
    },
    Cut {
        text: 32,
        output: 32,
        fields: 2,
        values: false,
    },
];

/// The most of a key's or a tool's name.
const NAME_BYTES: usize = 60;

/// The threads of an activity put up at `started_at`, the one that needs
/// the user first, then the running ones, oldest first so that they keep
/// their places, then the finished ones, newest first.
pub(super) fn arrange(threads: &[LiveThread], started_at: DateTime<Utc>) -> Vec<LiveThread> {
    let mut threads: Vec<LiveThread> = threads
        .iter()
        .filter(|t| t.phase != LivePhase::Ended || t.until.is_some_and(|until| until > started_at))
        .cloned()
        .collect();
    threads.sort_by_key(|t| match t.phase {
        LivePhase::Asking => (0, t.until, None, t.thread_id),
        LivePhase::Ended => (2, None, Some(Reverse(t.until)), t.thread_id),
        _ => (1, Some(t.since), None, t.thread_id),
    });
    threads
}

/// The news of `threads` as JSON, at most [`MAX_NEWS_BYTES`].
pub(super) fn write(threads: &[LiveThread], n: i64, at: DateTime<Utc>) -> serde_json::Result<Vec<u8>> {
    let mut shown = threads.len().min(SHOWN);
    let mut cuts = CUTS.iter();
    let mut cut = &CUTS[0];
    loop {
        if let Some(next) = cuts.next() {
            cut = next;
        } else {
            shown = shown.saturating_sub(1);
        }
        let news = LiveNews {
            n,
            at,
            threads: threads[..shown].iter().map(|t| cut.thread(t)).collect(),
            more: u32::try_from(threads.len() - shown).unwrap_or(u32::MAX),
        };
        let json = serde_json::to_vec(&news)?;
        if json.len() <= MAX_NEWS_BYTES || shown == 0 {
            return Ok(json);
        }
    }
}

impl Cut {
    fn name(&self) -> usize {
        self.text.min(NAME_BYTES)
    }

    fn thread(&self, t: &LiveThread) -> LiveThread {
        let text = |s: &String| cut_marked(s, self.text);
        LiveThread {
            title: cut_to_bytes(t.title.lines().next().unwrap_or_default(), self.text.min(100)).to_owned(),
            // What it did before is not shown beside what it asks.
            last: t.last.as_ref().filter(|_| t.ask.is_none()).map(|i| self.item(i)),
            now: t.now.as_ref().map(|i| self.item(i)),
            task: t.task.as_ref().map(text),
            ask: t.ask.clone().map(|mut ask| {
                ask.summary = cut_marked(&ask.summary, self.text);
                ask.details = self.fields(&ask.details);
                ask.item_id = None;
                ask
            }),
            end: t.end.clone().map(|mut end| {
                if let Some(error) = &mut end.error {
                    error.message = cut_to_bytes(&error.message, self.text).to_owned();
                }
                end.usage = None;
                end.harness_usage = None;
                end
            }),
            said: t
                .said
                .as_ref()
                .map(|s| cut_to_bytes(s.trim_start(), self.text).to_owned()),
            problem: t.problem.as_ref().map(|s| cut_to_bytes(s, self.text).to_owned()),
            ..t.clone()
        }
    }

    fn item(&self, item: &Item) -> Item {
        Item {
            id: cut_to_bytes(&item.id, self.name()).to_owned(),
            title: cut_to_bytes(&item.title, self.text).to_owned(),
            detail: match &item.detail {
                ItemDetail::ToolCall(call) => ItemDetail::ToolCall(self.call(call)),
                // That it thinks or writes is all the phone says of it.
                ItemDetail::AgentMessage(_) => ItemDetail::AgentMessage(Default::default()),
                _ => ItemDetail::Reasoning(Default::default()),
            },
        }
    }

    fn call(&self, call: &ToolCall) -> ToolCall {
        let mut call = call.clone();
        call.tool = cut_to_bytes(&call.tool, self.name()).to_owned();
        call.input = match &call.input {
            Value::Object(map) => Value::Object(self.fields(map)),
            _ => Value::Null,
        };
        if let Some(output) = &mut call.output
            && output.text.len() > self.output
        {
            output.text = tail_bytes(&output.text, self.output).to_owned();
            output.truncated = true;
        }
        call.terminal_id = None;
        call.duration_ms = None;
        call
    }

    /// The first fields. One whose value is left out stays, as null: the
    /// phone offers to approve only what it can show whole.
    fn fields(&self, map: &Map<String, Value>) -> Map<String, Value> {
        map.iter()
            .take(self.fields)
            .map(|(key, value)| {
                let value = match value {
                    Value::String(_) | Value::Number(_) | Value::Bool(_) if self.values => {
                        cut_strings(value, self.text)
                    }
                    // The edits of a call, whose names are all the phone says.
                    Value::Array(_) if self.values => Value::Array(Vec::new()),
                    _ => Value::Null,
                };
                (cut_to_bytes(key, self.name()).to_owned(), value)
            })
            .collect()
    }
}

/// `news` sealed with the phone's `key`: the nonce, the ciphertext and the
/// tag, which is how CryptoKit reads them. `None` when the cipher refuses.
pub(super) fn seal(key: &[u8; KEY_BYTES], news: Vec<u8>) -> Option<Vec<u8>> {
    let key = RandomizedNonceKey::new(&AES_256_GCM, key).ok()?;
    let mut text = news;
    let nonce = key
        .seal_in_place_append_tag(Aad::from(LIVE_NEWS_SEAL_CONTEXT), &mut text)
        .ok()?;
    Some([nonce.as_ref().as_slice(), &text].concat())
}

/// A push's payload. All Apple can read in it is when it was sent, until
/// when it holds, and the fixed words of `alert`.
pub(super) fn payload(
    sealed: &[u8],
    at: DateTime<Utc>,
    stale_at: Option<DateTime<Utc>>,
    alert: Option<PushKind>,
) -> Value {
    let mut aps = serde_json::json!({
        "timestamp": at.timestamp(),
        "event": "update",
        "content-state": { "sealed": BASE64.encode(sealed) },
    });
    if let Some(stale_at) = stale_at {
        aps["stale-date"] = stale_at.timestamp().into();
    }
    if let Some(kind) = alert {
        aps["alert"] = serde_json::json!({
            "title": ALERT_TITLE, "body": kind.alert_body(), "sound": "default",
        });
    }
    serde_json::json!({ "aps": aps })
}

/// The payload that takes an activity down at once, which a time in the
/// past asks for.
pub(super) fn farewell(at: DateTime<Utc>) -> Value {
    serde_json::json!({
        "aps": { "timestamp": at.timestamp(), "event": "end", "dismissal-date": at.timestamp() - 60 }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::aead::{LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
    use nanode_proto::EventData;
    use nanode_proto::common::{ApprovalKind, TurnStatus};
    use nanode_proto::events::{ApprovalRequested, TurnCompleted};
    use serde_json::json;
    use uuid::Uuid;

    fn at(second: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + second, 0).unwrap()
    }

    fn thread(id: u128, phase: LivePhase, since: i64) -> LiveThread {
        LiveThread {
            thread_id: Uuid::from_u128(id),
            title: format!("Thread {id}"),
            phase,
            since: at(since),
            until: None,
            last: None,
            now: None,
            task: None,
            ask: None,
            end: None,
            said: None,
            problem: None,
            pull_request: None,
            video: None,
        }
    }

    fn call(input: Value, output: &str) -> Item {
        let event = EventData::from_parts(
            "item.completed",
            json!({ "item": {
                "id": "toolu_1", "kind": "tool_call", "title": "A call", "tool": "bash", "channel": "shell",
                "input": input, "status": "ok",
                "output": { "text": output, "truncated": false, "total_bytes": output.len() },
            } }),
        );
        match event {
            Ok(EventData::ItemCompleted(e)) => e.item,
            other => panic!("{other:?}"),
        }
    }

    fn asking(id: u128, summary: &str, details: Value) -> LiveThread {
        LiveThread {
            until: Some(at(50)),
            ask: Some(ApprovalRequested {
                approval_id: Uuid::nil(),
                kind: ApprovalKind::Other,
                summary: summary.to_owned(),
                details: details.as_object().unwrap().clone(),
                item_id: Some("toolu_1".to_owned()),
                expires_at: None,
            }),
            ..thread(id, LivePhase::Asking, 0)
        }
    }

    fn read(json: &[u8]) -> LiveNews {
        serde_json::from_slice(json).unwrap()
    }

    #[test]
    fn who_needs_the_user_comes_first_and_the_rest_keep_their_places() {
        let ended = |id, until| LiveThread {
            until: Some(at(until)),
            ..thread(id, LivePhase::Ended, 0)
        };
        let threads = [
            ended(1, 80),
            thread(2, LivePhase::Working, 30),
            ended(3, 90),
            thread(4, LivePhase::Waiting, 20),
            asking(5, "May I?", json!({})),
            // Over before the activity was put up.
            ended(6, 5),
        ];
        let ids: Vec<u128> = arrange(&threads, at(10))
            .iter()
            .map(|t| t.thread_id.as_u128())
            .collect();
        assert_eq!(ids, [5, 4, 2, 3, 1]);
    }

    #[test]
    fn at_most_three_are_shown_and_the_rest_counted() {
        let threads: Vec<LiveThread> = (1..=5).map(|i| thread(i, LivePhase::Working, 0)).collect();
        let news = read(&write(&threads, 7, at(1)).unwrap());
        assert_eq!((news.n, news.threads.len(), news.more), (7, 3, 2));
    }

    #[test]
    fn a_usual_turn_is_told_whole() {
        let threads = [
            LiveThread {
                last: Some(call(
                    json!({ "command": "pnpm vitest run" }),
                    "Tests  241 passed (241)",
                )),
                now: Some(call(json!({ "path": "src/promo.ts" }), "")),
                ..thread(1, LivePhase::Working, 0)
            },
            asking(
                2,
                "Put it on staging?",
                json!({ "command": "pnpm run deploy --env=staging" }),
            ),
        ];
        let news = read(&write(&threads, 1, at(1)).unwrap());
        assert_eq!(news.threads[0].last, threads[0].last);
        assert_eq!(news.threads[0].now, threads[0].now);
        let ask = news.threads[1].ask.as_ref().unwrap();
        assert_eq!(ask.summary, "Put it on staging?");
        assert_eq!(ask.details["command"], "pnpm run deploy --env=staging");
    }

    #[test]
    fn what_is_cut_says_so() {
        let long = "x".repeat(5_000);
        let threads = [
            LiveThread {
                last: Some(call(
                    json!({ "command": long }),
                    &format!("{long}\nTests  2 passed (2)"),
                )),
                ..thread(1, LivePhase::Working, 0)
            },
            asking(2, &long, json!({ "command": long, "env": { "A": "1" } })),
        ];
        let news = read(&write(&threads, 1, at(1)).unwrap());
        let Some(ItemDetail::ToolCall(call)) = news.threads[0].last.as_ref().map(|i| &i.detail) else {
            panic!("{news:?}");
        };
        assert!(call.input["command"].as_str().unwrap().ends_with(" bytes cut]"));
        let output = call.output.as_ref().unwrap();
        assert!(output.truncated && output.text.ends_with("Tests  2 passed (2)"));
        let ask = news.threads[1].ask.as_ref().unwrap();
        assert!(ask.summary.ends_with(" bytes cut]"));
        assert!(ask.details["command"].as_str().unwrap().ends_with(" bytes cut]"));
        // Still there, though not told: the phone must not offer to approve.
        assert_eq!(ask.details["env"], Value::Null);
    }

    /// Whatever the texts, a push is one Apple takes.
    #[test]
    fn a_payload_always_fits() {
        for text in ["x", "\u{1}", "\"", "日", "🦀", "\n"].map(|c| c.repeat(9_000)) {
            let fields: Map<String, Value> = (0..40).map(|i| (format!("{i}{text}"), json!(text))).collect();
            let item = call(Value::Object(fields.clone()), &text);
            let base = |id, phase| LiveThread {
                title: text.clone(),
                last: Some(item.clone()),
                ..thread(id, phase, 0)
            };
            let threads = [
                LiveThread {
                    title: text.clone(),
                    last: Some(item.clone()),
                    ..asking(1, &text, Value::Object(fields.clone()))
                },
                LiveThread {
                    now: Some(item.clone()),
                    ..base(2, LivePhase::Working)
                },
                LiveThread {
                    task: Some(text.clone()),
                    ..base(3, LivePhase::Waiting)
                },
                LiveThread {
                    end: Some(TurnCompleted {
                        status: TurnStatus::Failed,
                        error: Some(nanode_proto::common::ErrorInfo::new("internal", text.clone())),
                        aborted_by: None,
                        usage: None,
                        harness_usage: None,
                        duration_ms: u64::MAX,
                    }),
                    ..base(4, LivePhase::Ended)
                },
                LiveThread {
                    said: Some(text.clone()),
                    pull_request: Some(Uuid::max()),
                    video: Some(Uuid::max()),
                    ..base(5, LivePhase::Ended)
                },
            ];
            // Each comes first in its turn.
            for first in 0..threads.len() {
                let mut threads = threads.to_vec();
                threads.rotate_left(first);
                let json = write(&threads, i64::MAX, at(1)).unwrap();
                let news = read(&json);
                assert!(!news.threads.is_empty(), "{:?}, {first}", text.chars().next());
                assert_eq!(news.threads.len() + news.more as usize, 5);
                let sealed = seal(&[7; KEY_BYTES], json).unwrap();
                let payload = payload(&sealed, at(1), Some(at(2)), Some(PushKind::NeedsInput)).to_string();
                assert!(payload.len() <= 4096, "{} bytes", payload.len());
            }
        }
    }

    #[test]
    fn only_the_key_opens_it() {
        let key = [7; KEY_BYTES];
        let news = write(&[thread(1, LivePhase::Working, 0)], 1, at(1)).unwrap();
        let sealed = seal(&key, news.clone()).unwrap();
        let open = |key: &[u8; KEY_BYTES], context: &[u8]| {
            let (nonce, text) = sealed.split_at(NONCE_LEN);
            let nonce = Nonce::try_assume_unique_for_key(nonce).unwrap();
            let mut text = text.to_vec();
            LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).unwrap())
                .open_in_place(nonce, Aad::from(context), &mut text)
                .ok()
                .map(|plain| plain.to_vec())
        };
        assert_eq!(open(&key, LIVE_NEWS_SEAL_CONTEXT), Some(news));
        assert_eq!(open(&[8; KEY_BYTES], LIVE_NEWS_SEAL_CONTEXT), None);
        assert_eq!(open(&key, b"another use"), None);
    }

    #[test]
    fn apple_reads_nothing_of_the_threads() {
        let payload = payload(&[1, 2, 3], at(1), None, Some(PushKind::TurnDone));
        assert_eq!(
            payload,
            json!({ "aps": {
                "timestamp": at(1).timestamp(), "event": "update", "content-state": { "sealed": "AQID" },
                "alert": { "title": "Nanode", "body": "A turn has ended.", "sound": "default" },
            } })
        );
    }
}
