//! What Claude Code says and what it is told, as the engine reads and writes it.

use super::super::plan::CONTINUE_ON_KEY;
use super::*;
use chrono::TimeZone;

/// Lines as Claude Code 2.1.346 wrote them (trimmed), in a run with a
/// shell command, recorded against a scripted model API.
const RUN: &str = r#"
{"type":"system","subtype":"init","cwd":"/w","session_id":"s-1","tools":["Bash"],"model":"m"}
{"type":"user","message":{"role":"user","content":"BASH please"},"session_id":"s-1","parent_tool_use_id":null,"uuid":"U1","isReplay":true}
{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_1","usage":{"input_tokens":11,"output_tokens":1,"cache_read_input_tokens":3,"cache_creation_input_tokens":2}}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hmm"}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig"}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_stop","index":0},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"run"}},"parent_tool_use_id":null}
{"type":"assistant","message":{"id":"msg_1","role":"assistant","content":[{"type":"text","text":"run"}]},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_stop","index":1},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"Bash","input":{}}},"parent_tool_use_id":null}
{"type":"assistant","message":{"id":"msg_1","role":"assistant","content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"echo hi","description":"say hi"}}]},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_stop","index":2},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":7}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"message_stop"},"parent_tool_use_id":null}
{"type":"control_request","request_id":"perm-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"echo hi"},"tool_use_id":"toolu_1"}}
{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"hi","is_error":false}]},"parent_tool_use_id":null,"uuid":"x"}
{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_2","usage":{"input_tokens":20}}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"done"}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_stop","index":0},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"message_stop"},"parent_tool_use_id":null}
{"type":"result","subtype":"success","is_error":false,"terminal_reason":"completed","result":"done"}
"#;

fn lines(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("json"))
        .collect()
}

/// Writes a prompt and gives its message the uuid the recording has.
fn prompt(t: &mut Translator, id: &str, text: &str, uuid: &str) -> Command {
    let cmd =
        t.command(&json!({"type": "prompt", "id": id, "message": text, "streamingBehavior": "followUp"}));
    if let Some(sent) = t.sent.last_mut() {
        sent.uuid = uuid.to_owned();
    }
    cmd
}

fn records(outs: &[Heard]) -> Vec<String> {
    outs.iter()
        .map(|o| match o {
            Heard::Record(r) => {
                let kind = r["type"].as_str().unwrap_or("").to_owned();
                match r["assistantMessageEvent"]["type"].as_str() {
                    Some(e) => format!("{kind}:{e}"),
                    None => kind,
                }
            }
            Heard::Child { .. } => "child".into(),
            Heard::ChildUsage(_) => "child_usage".into(),
            Heard::Permission(_) => "permission".into(),
            Heard::Reply(_) => "reply".into(),
            Heard::PlanLimited { .. } => "plan_limited".into(),
            Heard::AuthFailed => "auth_failed".into(),
            Heard::Idle { .. } => "idle".into(),
            Heard::Init { .. } => "init".into(),
        })
        .collect()
}

#[test]
fn a_prompt_while_idle_starts_a_run_and_one_while_busy_is_queued() {
    let mut t = Translator::default();
    let cmd = prompt(&mut t, "c1", " /help", "U1");
    assert_eq!(cmd.lines.len(), 1);
    assert_eq!(cmd.lines[0]["type"], "user");
    assert_eq!(cmd.lines[0]["message"]["content"], " /help");
    assert_eq!(cmd.records[0]["data"]["disposition"], "started");
    assert_eq!(cmd.records[0]["id"], "c1");
    assert_eq!(cmd.records[1]["type"], "agent_start");
    let cmd =
        t.command(&json!({"type": "prompt", "id": "c2", "message": "more", "streamingBehavior": "steer"}));
    assert_eq!(cmd.lines[0]["priority"], "next");
    assert_eq!(
        cmd.records,
        vec![
            json!({"type": "response", "id": "c2", "command": "prompt", "success": true, "data": {"disposition": "queued"}})
        ]
    );
}

#[test]
fn notes_go_before_the_text_in_the_same_message() {
    let mut t = Translator::default();
    let cmd =
        t.command(&json!({"type": "prompt", "id": "c1", "message": "go", "notes": "[Nanode notice] x"}));
    assert_eq!(
        cmd.lines[0]["message"]["content"],
        json!([{"type": "text", "text": "[Nanode notice] x"}, {"type": "text", "text": "go"}])
    );
}

#[test]
fn a_recorded_run_becomes_the_engines_records() {
    let mut t = Translator::default();
    prompt(&mut t, "c1", "BASH please", "U1");
    let outs: Vec<Heard> = lines(RUN).iter().flat_map(|l| t.output(l)).collect();
    assert_eq!(
        records(&outs),
        vec![
            "init",
            "message_end",
            "message_start",
            "message_update:thinking_start",
            "message_update:thinking_delta",
            "message_update:thinking_end",
            "message_update:text_start",
            "message_update:text_delta",
            "message_update:text_end",
            "tool_execution_start",
            "message_end",
            "permission",
            "tool_execution_end",
            "message_start",
            "message_update:text_start",
            "message_update:text_delta",
            "message_update:text_end",
            "message_end",
            "idle",
        ]
    );
    let Heard::Record(user) = &outs[1] else { panic!() };
    assert_eq!(user["message"], json!({"role": "user", "content": "BASH please"}));
    let Heard::Record(start) = &outs[2] else { panic!() };
    assert_eq!(start["message"]["responseId"], "msg_1");
    let Heard::Record(end) = &outs[10] else { panic!() };
    assert_eq!(end["message"]["stopReason"], "toolUse");
    assert_eq!(
        end["message"]["usage"],
        json!({"input": 11, "output": 7, "cacheRead": 3, "cacheWrite": 2})
    );
    let Heard::Record(tool) = &outs[9] else { panic!() };
    assert_eq!(tool["toolName"], "Bash");
    assert_eq!(tool["args"]["command"], "echo hi");
    let Heard::Permission(p) = &outs[11] else { panic!() };
    assert_eq!(
        (
            p.request_id.as_str(),
            p.tool.as_str(),
            p.tool_use_id.as_str(),
            p.child
        ),
        ("perm-1", "Bash", "toolu_1", false)
    );
    let Heard::Record(done) = &outs[12] else { panic!() };
    assert_eq!(done["toolName"], "Bash");
    assert_eq!(done["result"]["content"][0]["text"], "hi");
    assert_eq!(
        outs.last(),
        Some(&Heard::Idle {
            aborted: false,
            error: None
        })
    );
    assert!(!t.busy());
}

#[test]
fn a_queued_message_keeps_the_run_open_until_its_own_result() {
    let mut t = Translator::default();
    prompt(&mut t, "c1", "one", "U1");
    prompt(&mut t, "c2", "two", "U2");
    let result = json!({"type": "result", "is_error": false, "terminal_reason": "completed"});
    let replay = |uuid: &str, text: &str| json!({"type": "user", "message": {"role": "user", "content": text}, "uuid": uuid, "isReplay": true, "parent_tool_use_id": null});
    assert_eq!(records(&t.output(&replay("U1", "one"))), vec!["message_end"]);
    // U2 is still queued in Claude Code: no end yet.
    assert!(t.output(&result).is_empty());
    assert_eq!(records(&t.output(&replay("U2", "two"))), vec!["message_end"]);
    assert_eq!(
        t.output(&result),
        vec![Heard::Idle {
            aborted: false,
            error: None
        }]
    );
    // A local command's replay is nobody's input.
    assert!(t.output(&replay("other", "<local-command-stdout>")).is_empty());
}

#[test]
fn mcp_tools_lose_their_prefix_and_a_subagents_calls_are_its_own() {
    let mut t = Translator::default();
    let a = json!({"type": "assistant", "parent_tool_use_id": "toolu_task", "message": {"content": [
        {"type": "tool_use", "id": "toolu_c", "name": "Read", "input": {"file_path": "/a"}}]}});
    let outs = t.output(&a);
    assert_eq!(
        outs,
        vec![Heard::Child {
            agent: "toolu_task".into(),
            record: json!({
        "type": "tool_execution_start", "toolCallId": "toolu_c", "toolName": "Read", "args": {"file_path": "/a"}})
        }]
    );
    let m = json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
        {"type": "tool_use", "id": "toolu_m", "name": "mcp__nanode__task_start", "input": {"command": "make"}}]}});
    let Heard::Record(r) = &t.output(&m)[0] else {
        panic!()
    };
    assert_eq!(r["toolName"], "task_start");
    let u = json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [
        {"type": "tool_result", "tool_use_id": "toolu_m", "content": [{"type": "text", "text": "Started"}], "is_error": true}]}});
    let Heard::Record(r) = &t.output(&u)[0] else {
        panic!()
    };
    assert_eq!(
        (r["toolName"].as_str(), r["isError"].as_bool()),
        (Some("task_start"), Some(true))
    );
    // A subagent's model call counts.
    let s = |e: Value| json!({"type": "stream_event", "parent_tool_use_id": "toolu_task", "event": e});
    t.output(&s(
        json!({"type": "message_start", "message": {"usage": {"input_tokens": 5}}}),
    ));
    t.output(&s(
        json!({"type": "message_delta", "usage": {"output_tokens": 2}}),
    ));
    let used = t.output(&s(json!({"type": "message_stop"})));
    assert_eq!(
        used,
        vec![Heard::ChildUsage(HarnessUsage {
            input_tokens: 5,
            output_tokens: 2,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            model_calls: 1
        })]
    );
    // Permission asked by a subagent.
    let p = json!({"type": "control_request", "request_id": "r", "request": {"subtype": "can_use_tool",
        "tool_name": "mcp__nanode__browser_open", "input": {}, "tool_use_id": "t", "agent_id": "a1"}});
    let Heard::Permission(p) = &t.output(&p)[0] else {
        panic!()
    };
    assert!(p.child);
    assert_eq!(p.tool, "browser_open");
}

#[test]
fn an_abort_interrupts_once_and_the_run_ends_aborted() {
    let mut t = Translator::default();
    prompt(&mut t, "c1", "SLOW", "U1");
    prompt(&mut t, "c2", "queued", "U2");
    t.output(&json!({"type": "user", "message": {"content": "SLOW"}, "uuid": "U1", "isReplay": true}));
    let clear = t.command(&json!({"type": "clear_queue", "id": "c3"}));
    assert_eq!(
        clear.lines[0]["request"],
        json!({"subtype": "interrupt", "cancel_queued": true})
    );
    assert!(clear.records.is_empty());
    let abort = t.command(&json!({"type": "abort", "id": "c4"}));
    assert!(abort.lines.is_empty(), "one interrupt is enough");
    assert_eq!(abort.records[0]["command"], "abort");
    let outs = t.output(
        &json!({"type": "control_response", "response": {"subtype": "success", "request_id": "c3",
        "response": {"still_queued": [], "cancelled": ["U2"]}}}),
    );
    let Heard::Record(r) = &outs[0] else { panic!() };
    assert_eq!(r["data"]["followUp"], json!(["queued"]));
    let end = t.output(
        &json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
        "terminal_reason": "aborted_streaming"}),
    );
    assert_eq!(
        end,
        vec![Heard::Idle {
            aborted: true,
            error: None
        }]
    );
    // Idle, an abort is answered at once.
    let abort = t.command(&json!({"type": "abort", "id": "c5"}));
    assert!(abort.lines.is_empty());
    assert_eq!(abort.records[0]["success"], true);
}

#[test]
fn get_state_is_claude_codes_initialize() {
    let mut t = Translator::default();
    let cmd = t.command(&json!({"type": "get_state", "id": "c1"}));
    assert_eq!(
        cmd.lines[0],
        json!({"type": "control_request", "request_id": "c1", "request": {"subtype": "initialize"}})
    );
    let outs = t.output(&json!({"type": "control_response", "response": {"subtype": "success", "request_id": "c1", "response": {}}}));
    assert_eq!(
        outs,
        vec![Heard::Record(
            json!({"type": "response", "id": "c1", "command": "get_state", "success": true})
        )]
    );
    // Another control request is refused.
    let outs = t.output(
        &json!({"type": "control_request", "request_id": "q", "request": {"subtype": "elicitation"}}),
    );
    let Heard::Reply(r) = &outs[0] else { panic!() };
    assert_eq!(r["response"]["subtype"], "error");
}

/// The plan running out, as Claude Code 2.1.346 reported it against a
/// scripted API answering 429 with `anthropic-ratelimit-unified-status:
/// rejected` (the real service's lines are not verified).
const LIMIT: &str = r#"
{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1797048059,"rateLimitType":"five_hour","isUsingOverage":false}}
{"type":"user","message":{"role":"user","content":"LIMIT now"},"parent_tool_use_id":null,"uuid":"U1","isReplay":true}
{"type":"assistant","message":{"id":"a3","model":"<synthetic>","role":"assistant","content":[{"type":"text","text":"You've hit your 5-hour limit · resets 4am (UTC)"}]},"parent_tool_use_id":null,"error":"rate_limit","is_api_error_message":true,"api_error_status":429,"api_error":"usage_limit_reached","api_error_params":{"rate_limit_info":{"status":"rejected","resetsAt":1797048059,"rateLimitType":"five_hour"}}}
{"type":"result","subtype":"success","is_error":true,"terminal_reason":"api_error","api_error_status":429,"api_error":"usage_limit_reached","result":"You've hit your 5-hour limit · resets 4am (UTC)"}
"#;

#[test]
fn the_plans_limit_is_said_with_its_reset_and_the_run_fails() {
    let mut t = Translator::default();
    prompt(&mut t, "c1", "LIMIT now", "U1");
    let outs: Vec<Heard> = lines(LIMIT).iter().flat_map(|l| t.output(l)).collect();
    let reset = Utc.timestamp_opt(1_797_048_059, 0).single();
    // Said once, by the error that ends the run, not by the event.
    let limited: Vec<&Heard> = outs
        .iter()
        .filter(|h| matches!(h, Heard::PlanLimited { .. }))
        .collect();
    assert_eq!(limited, vec![&Heard::PlanLimited { resets_at: reset }]);
    assert_eq!(
        outs.last(),
        Some(&Heard::Idle {
            aborted: false,
            error: Some("429 You've hit your 5-hour limit · resets 4am (UTC)".into())
        })
    );
    // A transient 429 is a retry notice, not the plan.
    let retry = t.output(
        &json!({"type": "system", "subtype": "api_retry", "attempt": 1, "max_retries": 10,
        "retry_delay_ms": 500, "error_status": 429, "error": "rate_limit"}),
    );
    let Heard::Record(r) = &retry[0] else { panic!() };
    assert_eq!(r["type"], "auto_retry_start");
    assert_eq!(r["errorMessage"], "429 rate_limit");
    assert_eq!(retry.len(), 1);
    let allowed =
        t.output(&json!({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed_warning"}}));
    assert!(allowed.is_empty());
    let auth = t.output(
        &json!({"type": "assistant", "parent_tool_use_id": null, "error": "authentication_failed",
        "message": {"content": [{"type": "text", "text": "Invalid API key"}]}}),
    );
    assert_eq!(auth, vec![Heard::AuthFailed]);
}

#[test]
fn a_rejected_event_alone_is_not_the_end_of_the_plan() {
    let mut t = Translator::default();
    prompt(&mut t, "c1", "OVERAGE", "U1");
    let mut outs = t.output(
        &json!({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "resetsAt": 1_797_048_059,
        "isUsingOverage": true}}),
    );
    for line in [
        json!({"type": "user", "message": {"content": "OVERAGE"}, "uuid": "U1", "isReplay": true}),
        json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "a", "content": [{"type": "text", "text": "ok"}]}}),
        json!({"type": "result", "subtype": "success", "is_error": false, "terminal_reason": "completed"}),
    ] {
        outs.extend(t.output(&line));
    }
    assert!(!records(&outs).contains(&"plan_limited".to_owned()), "{outs:?}");
    // The error that ends a run takes the event's reset when it has none.
    prompt(&mut t, "c2", "LIMIT", "U2");
    t.output(&json!({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "resetsAt": 1_797_048_059}}));
    let outs = t.output(
        &json!({"type": "assistant", "parent_tool_use_id": null, "error": "rate_limit", "api_error": "usage_limit_reached",
        "message": {"content": [{"type": "text", "text": "You've hit your limit"}]}}),
    );
    assert_eq!(
        outs,
        vec![Heard::PlanLimited {
            resets_at: Utc.timestamp_opt(1_797_048_059, 0).single()
        }]
    );
}

#[test]
fn an_interrupt_with_nothing_running_ends_the_run() {
    // A queued message cancelled before it started: no `result` comes.
    let mut t = Translator::default();
    prompt(&mut t, "c1", "later", "U1");
    assert!(t.busy());
    t.command(&json!({"type": "abort", "id": "c2"}));
    let mut outs =
        t.output(&json!({"type": "command_lifecycle", "command_uuid": "U1", "state": "cancelled"}));
    outs.extend(t.output(
        &json!({"type": "control_response", "response": {"subtype": "success", "request_id": "c2",
        "response": {"still_queued": []}}}),
    ));
    assert_eq!(
        outs.iter()
            .filter(|h| matches!(h, Heard::Idle { .. }))
            .collect::<Vec<_>>(),
        vec![&Heard::Idle {
            aborted: true,
            error: None
        }]
    );
    assert!(!t.busy());

    // As Claude Code 2.1.346 does it: the running message's replay comes
    // after the interrupt's answer, and its `result` ends the run.
    let mut t = Translator::default();
    prompt(&mut t, "c1", "SLOW one", "U1");
    prompt(&mut t, "c2", "later", "U2");
    t.output(&json!({"type": "command_lifecycle", "command_uuid": "U1", "state": "started"}));
    t.command(&json!({"type": "clear_queue", "id": "c3"}));
    let mut outs =
        t.output(&json!({"type": "command_lifecycle", "command_uuid": "U2", "state": "cancelled"}));
    outs.extend(t.output(
        &json!({"type": "control_response", "response": {"subtype": "success", "request_id": "c3",
        "response": {"still_queued": [], "cancelled": ["U2"]}}}),
    ));
    assert!(!records(&outs).contains(&"idle".to_owned()), "{outs:?}");
    let replay = t
        .output(&json!({"type": "user", "message": {"content": "SLOW one"}, "uuid": "U1", "isReplay": true}));
    assert!(records(&replay).contains(&"message_end".to_owned()), "{replay:?}");
    let end = t.output(
        &json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
        "terminal_reason": "aborted_streaming"}),
    );
    assert_eq!(
        end,
        vec![Heard::Idle {
            aborted: true,
            error: None
        }]
    );
}

#[test]
fn a_resumed_run_queues_what_comes_next() {
    let mut t = Translator::resuming();
    let cont = t.command(&json!({"type": "continue", "message": CONTINUE_ON_KEY}));
    assert_eq!(cont.lines[0]["message"]["content"], CONTINUE_ON_KEY);
    assert!(cont.records.is_empty());
    let next = t.command(&json!({"type": "prompt", "id": "c9", "message": "and this"}));
    assert_eq!(next.records[0]["data"]["disposition"], "queued");
}
