//! The real `nanoded` with a stand-in for Pi that sends its first model call
//! before it writes `agent_start`: the race between the core reading
//! `agent_start` and the forwarder reading the open turn, made certain. The
//! call must still carry `x-nanode-turn` (events.md, Usage), and a call made
//! after a prompt Pi handled without a turn must not be held. Needs `node`;
//! skipped, with a message, without it.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{DEADLINE, ROOT_AGENT, Setup};
use nanode_proto::MessageMode;
use serde_json::Value;

/// Answers `get_state` and other commands with success. A `prompt` whose
/// text holds `HANDLED` is answered `handled` and followed by a model call.
/// Any other prompt is answered `started`, then its model call is sent and,
/// half a second later (the call is at the forwarder by then), `agent_start`
/// is written; `agent_settled` follows the call's answer. Each call's
/// status and duration go to `calls.log` beside the script.
const FAKE_PI: &str = r#"#!/usr/bin/env node
const fs = require('fs');
const path = require('path');
const http = require('http');
const readline = require('readline');

const log = path.join(__dirname, 'calls.log');
const models = JSON.parse(fs.readFileSync(path.join(process.env.PI_CODING_AGENT_DIR, 'models.json'), 'utf8'));
const base = new URL(Object.values(models.providers)[0].baseUrl);
const out = (record) => process.stdout.write(JSON.stringify(record) + '\n');
const note = (entry) => fs.appendFileSync(log, JSON.stringify(entry) + '\n');
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function call(label) {
  return new Promise((resolve) => {
    const started = Date.now();
    const body = JSON.stringify({ model: 'm', stream: true, max_tokens: 16, messages: [{ role: 'user', content: label }] });
    const req = http.request({
      host: base.hostname, port: base.port, path: '/v1/messages', method: 'POST',
      headers: { 'content-type': 'application/json', 'x-api-key': 'nanode-dummy-key' },
    }, (res) => {
      res.resume();
      res.on('end', () => { note({ label, status: res.statusCode, ms: Date.now() - started }); resolve(); });
    });
    req.on('error', (e) => { note({ label, error: String(e) }); resolve(); });
    req.end(body);
  });
}

readline.createInterface({ input: process.stdin }).on('line', async (line) => {
  const cmd = JSON.parse(line);
  const reply = (data) => out({ type: 'response', id: cmd.id, command: cmd.type, success: true, data });
  if (cmd.type !== 'prompt') { reply({}); return; }
  if (cmd.message.includes('HANDLED')) {
    reply({ disposition: 'handled' });
    await call('handled');
    return;
  }
  reply({ disposition: 'started' });
  const answered = call('first');
  await sleep(500);
  out({ type: 'agent_start' });
  await answered;
  out({ type: 'agent_end', messages: [] });
  out({ type: 'agent_settled', aborted: false });
});
"#;

/// Writes the stand-in into `dir`, or `None` (with a message) without `node`.
fn fake_pi(dir: &Path, test: &str) -> Option<PathBuf> {
    let node = std::process::Command::new("node").arg("--version").output();
    if !node.is_ok_and(|o| o.status.success()) {
        eprintln!("SKIPPED {test}: `node` is not on PATH");
        return None;
    }
    let bin = dir.join("fake-pi.js");
    std::fs::write(&bin, FAKE_PI).expect("write the stand-in");
    let mut perms = std::fs::metadata(&bin).expect("stat").permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
    std::fs::set_permissions(&bin, perms).expect("chmod");
    Some(bin)
}

/// The stand-in's entry for the call `label`, once it is written.
async fn call_entry(dir: &Path, label: &str) -> Value {
    let until = Instant::now() + DEADLINE;
    loop {
        let text = std::fs::read_to_string(dir.join("calls.log")).unwrap_or_default();
        if let Some(entry) = text
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|e| e["label"] == label)
        {
            return entry;
        }
        assert!(
            Instant::now() < until,
            "the stand-in never logged its `{label}` call"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_sent_before_agent_start_is_read_carries_the_turn_and_a_handled_prompt_holds_nothing() {
    let test = "a_call_sent_before_agent_start_is_read_carries_the_turn_and_a_handled_prompt_holds_nothing";
    let dir = tempfile::tempdir().expect("temporary directory");
    let Some(pi) = fake_pi(dir.path(), test) else {
        return;
    };
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;

    s.cp.input(1, MessageMode::Queue, "start a turn");
    let started = s.cp.wait_event("turn.started", |_| true).await;
    let turn = started.turn_id.expect("turn id");
    s.cp.wait_event("turn.completed", |e| e.turn_id == Some(turn))
        .await;
    let first = call_entry(dir.path(), "first").await;
    assert_eq!(first["status"], 200, "{first}");
    let requests = s.cp.model_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].header("x-nanode-turn"),
        Some(turn.to_string().as_str()),
        "the turn's first call carries the turn although it reached the forwarder before agent_start"
    );

    // Pi handles this prompt without a run: the expectation is withdrawn
    // and its call is not held for the forwarder's bound (two seconds).
    s.cp.input(2, MessageMode::Queue, "HANDLED");
    let handled = call_entry(dir.path(), "handled").await;
    assert_eq!(handled["status"], 200, "{handled}");
    let ms = handled["ms"].as_u64().expect("ms");
    assert!(ms < 1500, "a call with no turn coming is not held: {ms} ms");
    let requests = s.cp.model_requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].header("x-nanode-turn"), None);
}
