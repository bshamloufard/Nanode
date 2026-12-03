//! The real Pi (from `harness/node_modules`) against the fake Anthropic API
//! directly. Fake-only: proves Pi and the fake agree, nothing about the
//! provider.
//!
//! Needs `npm ci --ignore-scripts` in `harness/`. Without it these tests
//! print a notice and pass, so a checkout without Node still builds.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use nanode_fakes::anthropic::{FakeAnthropic, FakeAnthropicConfig, script};
use serde_json::{Value, json};

fn pi_bin() -> Option<PathBuf> {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../harness/node_modules/.bin/pi");
    if p.exists() {
        Some(p)
    } else {
        eprintln!(
            "SKIPPED: {} is missing; run `npm ci --ignore-scripts` in harness/",
            p.display()
        );
        None
    }
}

/// An agent dir pointing Pi at the fake with one model.
fn agent_dir(fake: &FakeAnthropic, reasoning: bool) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("agent dir");
    let models = json!({
        "providers": {
            "fake": {
                "name": "Fake Anthropic",
                "baseUrl": fake.base_url().as_str().trim_end_matches('/'),
                "api": "anthropic-messages",
                "apiKey": fake.api_key(),
                "models": [{
                    "id": "claude-opus-5-5",
                    "name": "Fake",
                    "reasoning": reasoning,
                    "input": ["text"],
                    "contextWindow": 200000,
                    "maxTokens": 32000,
                    "cost": {"input": 5, "output": 25, "cacheRead": 0.5, "cacheWrite": 6.25}
                }]
            }
        }
    });
    let settings = json!({
        "defaultProvider": "fake",
        "defaultModel": "claude-opus-5-5",
        "defaultThinkingLevel": "off",
        "defaultProjectTrust": "never",
        "cacheWarming": "off"
    });
    std::fs::write(dir.path().join("models.json"), models.to_string()).expect("models.json");
    std::fs::write(dir.path().join("settings.json"), settings.to_string()).expect("settings.json");
    dir
}

/// Runs `pi -p` in JSON mode; returns its stdout lines parsed.
async fn run_pi(pi: &Path, agent: &Path, cwd: &Path, prompt: &str) -> Vec<Value> {
    let child = tokio::process::Command::new(pi)
        .args([
            "--mode",
            "json",
            "-p",
            "--no-session",
            "--offline",
            "--no-extensions",
            "--no-approve",
            "--no-context-files",
            "--provider",
            "fake",
            "--model",
            "claude-opus-5-5",
            prompt,
        ])
        .current_dir(cwd)
        .env("PI_CODING_AGENT_DIR", agent)
        .env("PI_OFFLINE", "1")
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("no_proxy", "127.0.0.1,localhost")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("pi starts");
    let out = tokio::time::timeout(Duration::from_secs(90), child.wait_with_output())
        .await
        .expect("pi finishes in time")
        .expect("pi output");
    let stdout = String::from_utf8_lossy(&out.stdout);
    eprintln!("pi stderr: {}", String::from_utf8_lossy(&out.stderr));
    stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect()
}

#[tokio::test]
async fn pi_completes_a_scripted_two_step_conversation() {
    let Some(pi) = pi_bin() else { return };
    let fake = FakeAnthropic::start(FakeAnthropicConfig::default())
        .await
        .unwrap();
    let agent = agent_dir(&fake, false);
    let work = tempfile::tempdir().unwrap();
    let prompt = format!(
        "Leave a marker.\n{}",
        script(&[
            "say: Writing the marker.\nbash: echo pi-was-here > marker.txt && cat marker.txt",
            "say: All done.",
        ])
    );
    let events = run_pi(&pi, agent.path(), work.path(), &prompt).await;

    assert_eq!(
        std::fs::read_to_string(work.path().join("marker.txt")).expect("bash ran"),
        "pi-was-here\n"
    );
    let calls = fake.message_calls();
    assert_eq!(calls.len(), 2, "two model calls: {calls:#?}");
    for c in &calls {
        assert_eq!(c.status, 200, "{:?}", c.error);
        assert!(c.key_matched);
        assert!(c.stream);
        assert_eq!(c.path, "/v1/messages?beta=true");
        assert!(c.header("anthropic-version").is_some());
        assert!(
            c.body.get("thinking").is_none(),
            "reasoning off sends no thinking"
        );
    }
    assert_eq!(calls[0].step, Some(1));
    assert_eq!(calls[1].step, Some(2));
    let second = calls[1].body.to_string();
    assert!(second.contains("tool_result"), "{second}");
    assert!(second.contains("pi-was-here"), "{second}");
    let all = events.iter().map(Value::to_string).collect::<String>();
    assert!(all.contains("All done."), "pi reported the closing text");
}

#[tokio::test]
async fn pi_with_reasoning_off_sends_disabled_thinking_which_is_refused() {
    let Some(pi) = pi_bin() else { return };
    let fake = FakeAnthropic::start(FakeAnthropicConfig::default())
        .await
        .unwrap();
    let agent = agent_dir(&fake, true);
    let work = tempfile::tempdir().unwrap();
    let _ = run_pi(&pi, agent.path(), work.path(), "hello").await;
    let calls = fake.message_calls();
    assert!(!calls.is_empty());
    let c = &calls[0];
    assert_eq!(c.body["thinking"], json!({"type": "disabled"}));
    assert_eq!(c.status, 400);
    assert!(c.error.as_deref().unwrap().contains("thinking.type.disabled"));
}
