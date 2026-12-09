//! The user's secrets in the daemon (daemon-protocol.md, Secrets).
//!
//! The daemon asks `secrets.list` after every `welcome` and on every
//! `secrets.changed`, keeps the answer in memory only, and hands it to the
//! harness at its start and to whatever asks [`Secrets::environment`] (the
//! terminals). Values are written to no file and no log: [`Secrets`] has no
//! `Debug`, and the answer is never formatted.

use std::sync::{Arc, RwLock};

use nanode_proto::daemon::{DaemonToControl, SecretsListResult};
use nanode_proto::{ErrorInfo, Secret};
use serde_json::Value;

use crate::redact::Redactor;

/// The environment a new process adds: `(name, value)` pairs.
pub use crate::term::EnvFn;

/// Whether `name` is one a secret may not have: the machine sets it
/// itself, or it would change how the agent's programs run or where their
/// traffic goes (a secret named `HTTPS_PROXY` would send the agent's model
/// calls through that proxy).
pub fn is_reserved(name: &str) -> bool {
    nanode_proto::client::is_reserved_secret_name(name)
}

/// Whether `name` is a name a secret may have: `[A-Z_][A-Z0-9_]{0,63}`
/// (client-protocol.md, Secrets).
fn is_valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_uppercase() || c == '_')
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// The current secrets. Clones share them.
#[derive(Clone, Default)]
pub struct Secrets {
    current: Arc<RwLock<Vec<(String, Secret)>>>,
}

impl Secrets {
    /// Replaces the secrets with the ones `list` gives, leaving out reserved
    /// and malformed names and values a process environment cannot hold (a
    /// NUL byte). Returns the names left out, for the log.
    pub fn set(&self, list: SecretsListResult) -> Vec<String> {
        let mut kept: Vec<(String, Secret)> = Vec::new();
        let mut left_out = Vec::new();
        for secret in list.secrets {
            let usable = is_valid_name(&secret.name)
                && !is_reserved(&secret.name)
                && !secret.value.expose().contains('\0')
                && !kept.iter().any(|(n, _)| *n == secret.name);
            if usable {
                kept.push((secret.name, secret.value));
            } else {
                left_out.push(secret.name);
            }
        }
        *self
            .current
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = kept;
        left_out
    }

    /// The current secrets as `(name, value)`.
    pub fn pairs(&self) -> Vec<(String, String)> {
        self.current
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(name, value)| (name.clone(), value.expose().to_owned()))
            .collect()
    }

    /// The function a terminal calls for the secrets to add to a new
    /// shell's environment: the current ones, reserved names left out.
    pub fn environment(&self) -> EnvFn {
        let secrets = self.clone();
        Arc::new(move || secrets.pairs())
    }
}

/// What became of one `secrets.list`.
pub enum Answer {
    /// The secrets, read.
    List(SecretsListResult),
    /// It failed; the code says why.
    Failed(String),
}

/// Reads the answer to `secrets.list`. A malformed one is a failure whose
/// description never quotes the answer (it holds values).
pub fn read_answer(outcome: Result<Value, ErrorInfo>) -> Answer {
    match outcome {
        Ok(value) => match serde_json::from_value::<SecretsListResult>(value) {
            Ok(list) => Answer::List(list),
            Err(_) => Answer::Failed("a malformed answer".to_owned()),
        },
        Err(e) => Answer::Failed(e.code.to_string()),
    }
}

/// Scrubs what the agent can write into a message that is not an event or
/// a delta (those are scrubbed where they are made): a request's params
/// (an approval's text, a pull request's title and body, an artifact's
/// name), an answer's result and error, a restore's error and warnings,
/// the background tasks' commands and titles in a status.
pub fn scrub_message(redactor: &Redactor, msg: DaemonToControl) -> DaemonToControl {
    match msg {
        DaemonToControl::Req(req) => {
            let msg = DaemonToControl::Req(req);
            let Ok(value) = serde_json::to_value(&msg) else {
                return msg;
            };
            let scrubbed = redactor.json(&value);
            if scrubbed == value {
                return msg;
            }
            match serde_json::from_value(scrubbed) {
                Ok(scrubbed) => scrubbed,
                // A value equal to one of the protocol's own words.
                Err(_) => {
                    tracing::warn!("a request could not be scrubbed");
                    msg
                }
            }
        }
        DaemonToControl::Res(mut res) => {
            res.result = res.result.map(|v| redactor.json(&v));
            if let Some(e) = &mut res.error {
                e.message = redactor.text(&e.message);
            }
            DaemonToControl::Res(res)
        }
        // The background tasks' commands and titles are the agent's.
        DaemonToControl::Status(mut status) => {
            for task in &mut status.tasks {
                task.command = redactor.text(&task.command);
                task.title = redactor.text(&task.title);
            }
            DaemonToControl::Status(status)
        }
        DaemonToControl::RestoreDone(mut done) => {
            if let Some(e) = &mut done.error {
                e.message = redactor.text(&e.message);
            }
            for w in &mut done.warnings {
                *w = redactor.text(w);
            }
            DaemonToControl::RestoreDone(done)
        }
        other => other,
    }
}

/// When to ask `secrets.list`, as the core keeps it: one request at a time,
/// and one more when a change arrived while one was out.
#[derive(Debug, Default)]
pub struct Asking {
    out: bool,
    again: bool,
    /// The first answer (or failure) of this daemon came: the harness may
    /// start.
    pub settled: bool,
    /// A failure was reported in a notice, and no answer came since.
    pub failure_said: bool,
}

impl Asking {
    /// After a `welcome`: whether to send a request. One already out is
    /// sent again on the new connection by the core.
    pub fn on_connect(&mut self) -> bool {
        if self.out {
            return false;
        }
        self.out = true;
        true
    }

    /// On `secrets.changed`: whether to send a request now. One already out
    /// may carry the old values, so another follows its answer.
    pub fn on_change(&mut self) -> bool {
        if self.out {
            self.again = true;
            return false;
        }
        self.out = true;
        true
    }

    /// An answer came: whether to ask again at once. None is out now, so
    /// the [`Asking::on_change`] that asks again sends the request.
    pub fn on_answer(&mut self) -> bool {
        self.settled = true;
        self.out = false;
        std::mem::take(&mut self.again)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanode_proto::daemon::SecretValue;

    fn list(pairs: &[(&str, &str)]) -> SecretsListResult {
        SecretsListResult {
            secrets: pairs
                .iter()
                .map(|(name, value)| SecretValue {
                    name: (*name).to_owned(),
                    value: Secret::new(*value),
                })
                .collect(),
        }
    }

    #[test]
    fn reserved_and_malformed_names_are_left_out() {
        let secrets = Secrets::default();
        let left_out = secrets.set(list(&[
            ("NPM_TOKEN", "nanode-dummy-npm"),
            ("PATH", "/evil"),
            ("PI_OFFLINE", "0"),
            ("NANODE_HOME", "/x"),
            ("LD_PRELOAD", "/x.so"),
            ("lower", "x"),
            ("A=B", "x"),
            ("NUL_VALUE", "a\0b"),
            ("NPM_TOKEN", "second"),
        ]));
        assert_eq!(
            secrets.pairs(),
            [("NPM_TOKEN".to_owned(), "nanode-dummy-npm".to_owned())]
        );
        assert_eq!(
            left_out,
            [
                "PATH",
                "PI_OFFLINE",
                "NANODE_HOME",
                "LD_PRELOAD",
                "lower",
                "A=B",
                "NUL_VALUE",
                "NPM_TOKEN"
            ]
        );
        let env = secrets.environment();
        secrets.set(list(&[("OTHER", "nanode-dummy-other")]));
        assert_eq!(env(), [("OTHER".to_owned(), "nanode-dummy-other".to_owned())]);
    }

    #[test]
    fn a_malformed_answer_is_a_failure_that_quotes_nothing() {
        let Answer::Failed(why) = read_answer(Ok(serde_json::json!({"secrets": "nanode-dummy-leak"}))) else {
            panic!("a malformed answer was taken");
        };
        assert!(!why.contains("leak"), "{why}");
        assert!(matches!(
            read_answer(Err(ErrorInfo::new("internal", "x"))),
            Answer::Failed(code) if code == "internal"
        ));
        assert!(matches!(
            read_answer(Ok(serde_json::json!({"secrets": [{"name": "A_B", "value": "v"}]}))),
            Answer::List(l) if l.secrets.len() == 1
        ));
    }

    /// The core's use of [`Asking`]: it asks when `on_connect` or
    /// `on_change` says so, and on an answer that asks again it calls
    /// `on_change` (`ask_secrets(true)`).
    #[derive(Default)]
    struct Core {
        asking: Asking,
        out: usize,
    }

    impl Core {
        /// Runs `steps`; returns how many requests were sent.
        fn run(&mut self, steps: &[&str]) -> usize {
            let mut sent = 0;
            for step in steps {
                let send = match *step {
                    // The one out is sent again on the new connection.
                    "connect" => self.asking.on_connect(),
                    "change" => self.asking.on_change(),
                    "answer" => {
                        assert_eq!(self.out, 1, "an answer to the one request out");
                        self.out = 0;
                        self.asking.on_answer() && self.asking.on_change()
                    }
                    other => panic!("{other}"),
                };
                if send {
                    sent += 1;
                    self.out += 1;
                    assert_eq!(self.out, 1, "one request at a time");
                }
            }
            sent
        }
    }

    #[test]
    fn one_request_at_a_time_and_one_more_after_a_change() {
        let mut c = Core::default();
        assert_eq!(c.run(&["connect", "connect"]), 1);
        // Changes while it is out: one more request, after its answer.
        assert_eq!(c.run(&["change", "change", "answer"]), 1);
        assert!(c.asking.settled);
        assert_eq!(c.run(&["answer"]), 0);
        // Never stuck: every later change and reconnect asks.
        assert_eq!(c.run(&["change", "answer", "connect", "answer", "change"]), 3);
    }
}
