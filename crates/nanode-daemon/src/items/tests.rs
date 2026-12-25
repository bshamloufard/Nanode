//! What the records of a run come to as items.

use super::*;
use nanode_proto::events::ToolChannel;
use serde_json::json;

fn deltas(out: &[Out]) -> Vec<(u64, String)> {
    out.iter()
        .filter_map(|o| match o {
            Out::Delta(d) => Some((d.offset, d.text.clone())),
            Out::Event(_) => None,
        })
        .collect()
}

fn types(out: &[Out]) -> Vec<String> {
    out.iter()
        .filter_map(|o| match o {
            Out::Event(e) => Some(e.tag().to_owned()),
            Out::Delta(_) => None,
        })
        .collect()
}

/// The id of the item a message with no `responseId` starts.
fn first_fallback_id(items: &mut Items) -> String {
    let r = Redactor::default();
    items.message_start(&json!({"role": "assistant"}));
    items.message_update(
        Streamed::from_value(&json!({"type": "text_start", "contentIndex": 0})),
        &r,
    );
    let out = items.message_update(
        Streamed::from_value(&json!({"type": "text_delta", "contentIndex": 0, "delta": "hello"})),
        &r,
    );
    out.iter()
        .find_map(|o| match o {
            Out::Event(EventData::ItemStarted(e)) => Some(e.item.id.clone()),
            _ => None,
        })
        .expect("an item started")
}

#[test]
fn ids_made_without_a_response_id_do_not_repeat_in_the_next_turn() {
    // A client keys an item by its id alone (events.md, Items).
    let first = first_fallback_id(&mut Items::for_turn(Uuid::now_v7()));
    let second = first_fallback_id(&mut Items::for_turn(Uuid::now_v7()));
    assert_ne!(first, second);
    assert!(nanode_proto::is_valid_opaque_id(&first), "{first}");
}

#[test]
fn text_blocks_become_items_with_adding_offsets_and_empty_ones_none() {
    let r = Redactor::default();
    let mut items = Items::default();
    items.message_start(&json!({"role": "assistant", "responseId": "msg_1"}));
    let mut out = Vec::new();
    out.extend(items.message_update(
        Streamed::from_value(&json!({"type": "text_start", "contentIndex": 0})),
        &r,
    ));
    out.extend(items.message_update(
        Streamed::from_value(&json!({"type": "text_end", "contentIndex": 0, "content": ""})),
        &r,
    ));
    assert!(out.is_empty(), "an empty block makes no item");
    out.extend(items.message_update(
        Streamed::from_value(&json!({"type": "text_start", "contentIndex": 1})),
        &r,
    ));
    for d in ["Hé", "llo ", "日本"] {
        out.extend(items.message_update(
            Streamed::from_value(&json!({"type": "text_delta", "contentIndex": 1, "delta": d})),
            &r,
        ));
    }
    out.extend(items.message_update(
        Streamed::from_value(&json!({"type": "text_end", "contentIndex": 1, "content": "Héllo 日本"})),
        &r,
    ));
    assert_eq!(types(&out), vec!["item.started", "item.completed"]);
    assert_eq!(
        deltas(&out),
        vec![(0, "Hé".into()), (2, "llo ".into()), (6, "日本".into())]
    );
    let Out::Event(EventData::ItemCompleted(done)) = &out[out.len() - 1] else {
        panic!()
    };
    assert_eq!(done.item.id, "msg_1:1");
    assert_eq!(
        serde_json::to_value(&done.item).unwrap(),
        json!({"id": "msg_1:1", "kind": "agent_message", "title": "Message", "text": "Héllo 日本"})
    );
}

#[test]
fn an_aborted_stream_is_closed_by_message_end_and_repaired_until_then() {
    let r = Redactor::default();
    let mut items = Items::default();
    items.message_start(&json!({"responseId": "msg_2"}));
    items.message_update(
        Streamed::from_value(&json!({"type": "thinking_start", "contentIndex": 0})),
        &r,
    );
    items.message_update(
        Streamed::from_value(&json!({"type": "thinking_delta", "contentIndex": 0, "delta": "hmm"})),
        &r,
    );
    let repair = items.repair();
    assert_eq!(repair.len(), 1);
    assert_eq!((repair[0].offset, repair[0].text.as_str()), (0, "hmm"));
    let out = items.message_end(&r);
    assert_eq!(types(&out), vec!["item.completed"]);
    assert!(items.repair().is_empty());
}

#[test]
fn bash_output_is_sent_as_suffixes_and_stops_when_it_does_not_extend() {
    let r = Redactor::default();
    let mut items = Items::default();
    let start = json!({"toolCallId": "toolu_1", "toolName": "bash", "args": {"command": "make\nall"}});
    let out = items.tool_start(&start, &r);
    let Out::Event(EventData::ItemStarted(started)) = &out[0] else {
        panic!()
    };
    assert_eq!(started.item.title, "make");
    let up = |text: &str| json!({"toolCallId": "toolu_1", "partialResult": {"content": [{"type": "text", "text": text}]}});
    let mut out = Vec::new();
    out.extend(items.tool_update(
        &json!({"toolCallId": "toolu_1", "partialResult": {"content": []}}),
        &r,
    ));
    out.extend(items.tool_update(&up("a\n"), &r));
    out.extend(items.tool_update(&up("a\nb\n"), &r));
    assert_eq!(deltas(&out), vec![(0, "a\n".into()), (2, "b\n".into())]);
    assert_eq!(items.repair()[0].text, "a\nb\n");
    assert!(items.tool_update(&up("x"), &r).is_empty());
    assert!(
        items.tool_update(&up("a\nb\nc\n"), &r).is_empty(),
        "stopped for good"
    );
    let end = json!({"toolCallId": "toolu_1", "toolName": "bash", "isError": false, "durationMs": 7,
        "result": {"content": [{"type": "text", "text": "a\nb\nc\n"}], "structuredContent": {"exit_code": 2}}});
    let out = items.tool_end(&end, &r);
    let Out::Event(EventData::ItemCompleted(done)) = &out[0] else {
        panic!()
    };
    let v = serde_json::to_value(&done.item).unwrap();
    assert_eq!(v["status"], "ok");
    assert_eq!(v["exit_code"], 2);
    assert_eq!(v["duration_ms"], 7);
    assert_eq!(v["channel"], "shell");
    assert_eq!(
        v["output"],
        json!({"text": "a\nb\nc\n", "truncated": false, "total_bytes": 6})
    );
}

#[test]
fn other_tools_send_an_update_only_when_it_extends_and_tokens_are_redacted() {
    let r = Redactor::default();
    r.add("git_token", "nanode-dummy-git-7");
    let mut items = Items::default();
    items.tool_start(
        &json!({"toolCallId": "t2", "toolName": "custom", "args": {"x": "nanode-dummy-git-7"}}),
        &r,
    );
    let up = |text: &str| json!({"toolCallId": "t2", "partialResult": {"content": [{"type": "text", "text": text}]}});
    assert_eq!(
        deltas(&items.tool_update(&up("step 1"), &r)),
        vec![(0, "step 1".into())]
    );
    assert!(items.tool_update(&up("other"), &r).is_empty());
    assert_eq!(
        deltas(&items.tool_update(&up("step 1 nanode-dummy-git-7"), &r)),
        vec![(6, " [redacted:git_token]".into())]
    );
    let out = items.close_all(&r);
    let Out::Event(EventData::ItemCompleted(done)) = &out[0] else {
        panic!()
    };
    let v = serde_json::to_value(&done.item).unwrap();
    assert_eq!(v["status"], "error");
    assert_eq!(v["input"], json!({"x": "[redacted:git_token]"}));
    assert_eq!(v["channel"], "other");
}

/// Everything `out` sends, deltas and events, as one text; and the
/// deltas joined.
fn sent(out: &[Out]) -> (String, String) {
    let mut all = String::new();
    let mut joined = String::new();
    for o in out {
        match o {
            Out::Delta(d) => {
                all.push_str(&d.text);
                joined.push_str(&d.text);
            }
            Out::Event(e) => all.push_str(&format!("{e:?}")),
        }
    }
    (all, joined)
}

#[test]
fn a_value_split_across_deltas_is_never_sent_and_other_text_is_not_held() {
    let r = Redactor::default();
    let value = "tok-1-nanode-dummy";
    r.add_secrets([("APP_TOKEN", value)]);
    let text = format!("before {value} after");
    let want = "before [redacted:APP_TOKEN] after";
    for cut in 1..text.len() {
        let (a, b) = text.split_at(cut);
        // Message text.
        let mut items = Items::default();
        items.message_start(&json!({"responseId": "m"}));
        let mut out = items.message_update(
            Streamed::from_value(&json!({"type": "text_start", "contentIndex": 0})),
            &r,
        );
        for d in [a, b] {
            out.extend(items.message_update(
                Streamed::from_value(&json!({"type": "text_delta", "contentIndex": 0, "delta": d})),
                &r,
            ));
        }
        out.extend(items.message_update(
            Streamed::from_value(&json!({"type": "text_end", "contentIndex": 0, "content": text})),
            &r,
        ));
        let (all, joined) = sent(&out);
        assert!(!all.contains(value), "message, cut at {cut}: {all}");
        assert_eq!(joined, want, "message, cut at {cut}");
        // An aborted message, closed by its end.
        let mut items = Items::default();
        items.message_start(&json!({"responseId": "m"}));
        let mut out = items.message_update(
            Streamed::from_value(&json!({"type": "text_start", "contentIndex": 0})),
            &r,
        );
        for d in [a, b] {
            out.extend(items.message_update(
                Streamed::from_value(&json!({"type": "text_delta", "contentIndex": 0, "delta": d})),
                &r,
            ));
        }
        out.extend(items.message_end(&r));
        let (all, joined) = sent(&out);
        assert!(!all.contains(value), "aborted message, cut at {cut}: {all}");
        assert_eq!(joined, want, "aborted message, cut at {cut}");
        // A command's output.
        let mut items = Items::default();
        let mut out = items.tool_start(
            &json!({"toolCallId": "t", "toolName": "bash", "args": {"command": "env"}}),
            &r,
        );
        for partial in [a, &text] {
            out.extend(items.tool_update(
                &json!({"toolCallId": "t", "partialResult": {"content": [{"type": "text", "text": partial}]}}),
                &r,
            ));
        }
        out.extend(items.tool_end(
            &json!({"toolCallId": "t", "toolName": "bash", "result": {"content": [{"type": "text", "text": text}]}}),
            &r,
        ));
        let (all, joined) = sent(&out);
        assert!(!all.contains(value), "tool output, cut at {cut}: {all}");
        assert_eq!(joined, want, "tool output, cut at {cut}");
    }
    // Text whose end could not start a value is sent at once.
    let mut items = Items::default();
    items.message_start(&json!({"responseId": "m"}));
    items.message_update(
        Streamed::from_value(&json!({"type": "text_start", "contentIndex": 0})),
        &r,
    );
    let out = items.message_update(
        Streamed::from_value(&json!({"type": "text_delta", "contentIndex": 0, "delta": "all good"})),
        &r,
    );
    assert_eq!(deltas(&out), vec![(0, "all good".into())]);
    // Its end held only while it could, and released with what follows.
    let out = items.message_update(
        Streamed::from_value(&json!({"type": "text_delta", "contentIndex": 0, "delta": " tok-1"})),
        &r,
    );
    assert_eq!(deltas(&out), vec![(8, " ".into())]);
    let out = items.message_update(
        Streamed::from_value(&json!({"type": "text_delta", "contentIndex": 0, "delta": " ok"})),
        &r,
    );
    assert_eq!(deltas(&out), vec![(9, "tok-1 ok".into())]);
}

#[test]
fn long_tool_output_is_repaired_from_its_last_32_kib() {
    let r = Redactor::default();
    let mut items = Items::default();
    items.tool_start(
        &json!({"toolCallId": "t3", "toolName": "bash", "args": {"command": "yes"}}),
        &r,
    );
    let mut acc = String::new();
    for _ in 0..50 {
        acc.push_str(&"y\n".repeat(1000));
        items.tool_update(
            &json!({"toolCallId": "t3", "partialResult": {"content": [{"type": "text", "text": acc}]}}),
            &r,
        );
    }
    let repair = &items.repair()[0];
    assert_eq!(repair.text.len(), STREAM_WINDOW_BYTES);
    assert_eq!(repair.offset as usize + repair.text.len(), acc.len());
}

/// The output `close_all` gives a tool that streamed `chunks`.
fn closed_output(chunks: &[String]) -> Value {
    let r = Redactor::default();
    let mut items = Items::default();
    items.tool_start(
        &json!({"toolCallId": "t4", "toolName": "bash", "args": {"command": "x"}}),
        &r,
    );
    let mut acc = String::new();
    for chunk in chunks {
        acc.push_str(chunk);
        items.tool_update(
            &json!({"toolCallId": "t4", "partialResult": {"content": [{"type": "text", "text": acc}]}}),
            &r,
        );
    }
    let out = items.close_all(&r);
    let Out::Event(EventData::ItemCompleted(done)) = &out[0] else {
        panic!()
    };
    serde_json::to_value(&done.item).unwrap()["output"].clone()
}

#[test]
fn close_all_keeps_the_output_cap_and_the_real_total() {
    // Short: all of it.
    let v = closed_output(&["ab".into(), "cd".into()]);
    assert_eq!(v, json!({"text": "abcd", "truncated": false, "total_bytes": 4}));

    // Within the window but over the cap: head and tail, as tool_end
    // would give them.
    let whole: String = (0..40_000).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
    let chunks: Vec<String> = whole
        .as_bytes()
        .chunks(1000)
        .map(|c| String::from_utf8(c.to_vec()).unwrap())
        .collect();
    let v = closed_output(&chunks);
    assert_eq!(v, serde_json::to_value(ToolOutput::from_full(&whole)).unwrap(),);

    // Far past the window, with characters of several bytes cut at the
    // head's end: the head is one piece and the total is real.
    let mut chunks = vec!["h".repeat(TOOL_OUTPUT_HEAD_BYTES - 1), "日本".into(), "x".into()];
    chunks.extend((0..100).map(|i| format!("{i:04}").repeat(500)));
    let whole: String = chunks.concat();
    let v = closed_output(&chunks);
    let text = v["text"].as_str().unwrap();
    assert_eq!(v["truncated"], true);
    assert_eq!(v["total_bytes"], whole.len() as u64);
    assert!(text.len() <= TOOL_OUTPUT_HEAD_BYTES + TOOL_OUTPUT_TAIL_BYTES);
    let head = "h".repeat(TOOL_OUTPUT_HEAD_BYTES - 1);
    assert!(text.starts_with(&head));
    assert!(
        !text[head.len()..].starts_with('x'),
        "the head skipped a character"
    );
    assert!(text.ends_with(tail_bytes(&whole, TOOL_OUTPUT_TAIL_BYTES)));
}

fn item_of(out: &[Out]) -> (String, ToolCall) {
    match out.last() {
        Some(Out::Event(EventData::ItemStarted(e) | EventData::ItemCompleted(e))) => match &e.item.detail {
            ItemDetail::ToolCall(call) => (e.item.id.clone(), call.clone()),
            other => panic!("not a tool call: {other:?}"),
        },
        other => panic!("not an item event: {other:?}"),
    }
}

#[test]
fn a_subagents_tool_calls_carry_its_id_and_ids_of_their_own() {
    let r = Redactor::default();
    let start = |id: &str| json!({"toolCallId": id, "toolName": "bash", "args": {"command": "ls"}});
    let mut main = Items::for_turn(Uuid::now_v7());
    let (main_id, main_call) = item_of(&main.tool_start(&start("toolu_01AbC"), &r));
    assert_eq!(main_id, "toolu_01AbC");
    assert_eq!(main_call.agent_id, None);
    assert_eq!(
        main_call.terminal_id.as_deref(),
        Some(nanode_proto::AGENT_TERMINAL_ID)
    );

    let agent = item_id("toolu_01SubagentCallId");
    let mut child = Items::for_agent(&agent);
    // A child's Pi may give the same call ids as the main one does.
    let out = child.tool_start(&start("toolu_01AbC"), &r);
    let (id, call) = item_of(&out);
    assert_ne!(id, main_id);
    assert!(nanode_proto::is_valid_opaque_id(&id), "{id}");
    assert_eq!(id, item_id("toolu_01SubagentCallId/toolu_01AbC"));
    assert_eq!(call.agent_id.as_deref(), Some(agent.as_str()));
    assert_eq!(
        call.terminal_id, None,
        "a subagent's shell is not the agent terminal"
    );
    assert_eq!(call.channel, ToolChannel::Shell);
    // A long pair still makes a valid id, the same each time.
    let long = Items::for_agent(&"a".repeat(64)).tool_item_id(&"b".repeat(64));
    assert!(nanode_proto::is_valid_opaque_id(&long), "{long}");
    assert_eq!(
        long,
        Items::for_agent(&"a".repeat(64)).tool_item_id(&"b".repeat(64))
    );
    // Its end and close carry them too.
    let end = json!({"toolCallId": "toolu_01AbC", "toolName": "bash", "result": {"content": [{"type": "text", "text": "x"}]}});
    let (end_id, end_call) = item_of(&child.tool_end(&end, &r));
    assert_eq!(end_id, id);
    assert_eq!(end_call.agent_id.as_deref(), Some(agent.as_str()));
    child.tool_start(&start("toolu_02"), &r);
    let (_, closed) = item_of(&child.close_all(&r));
    assert_eq!(closed.status, ToolStatus::Error);
    assert_eq!(closed.agent_id.as_deref(), Some(agent.as_str()));
}
