//! The channel and the title a tool call is shown with (the tables in
//! harness-pi.md and harness-claude-code.md).

use nanode_proto::events::ToolChannel;
use serde_json::Value;

/// The channel and title for a tool, from the tables in harness-pi.md and
/// harness-claude-code.md.
pub(super) fn channel_and_title(tool: &str, args: &Value) -> (ToolChannel, String) {
    let arg = |name: &str| args.get(name).and_then(Value::as_str).map(str::to_owned);
    match tool {
        "bash" => (
            ToolChannel::Shell,
            arg("command").unwrap_or_else(|| tool.to_owned()),
        ),
        // Background tasks (tasks.rs): the shell's work, beside it.
        "task_start" => (
            ToolChannel::Shell,
            arg("command").unwrap_or_else(|| "Start a background task".to_owned()),
        ),
        "task_output" => (
            ToolChannel::Shell,
            arg("task_id").map_or_else(
                || "Background tasks".to_owned(),
                |id| format!("Output of task {id}"),
            ),
        ),
        "task_stop" => (
            ToolChannel::Shell,
            arg("task_id").map_or_else(|| "Stop a task".to_owned(), |id| format!("Stop task {id}")),
        ),
        // Claude Code's own tools (harness-claude-code.md, Items).
        "Bash" => (
            ToolChannel::Shell,
            arg("command").unwrap_or_else(|| tool.to_owned()),
        ),
        "Read" | "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => (
            ToolChannel::Files,
            arg("file_path")
                .or_else(|| arg("notebook_path"))
                .unwrap_or_else(|| tool.to_owned()),
        ),
        "Glob" | "Grep" => (
            ToolChannel::Files,
            arg("pattern").unwrap_or_else(|| tool.to_owned()),
        ),
        "Task" | "Agent" => (
            ToolChannel::Agent,
            arg("description")
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| "Subagent".to_owned()),
        ),
        "WebFetch" => (
            ToolChannel::Other,
            arg("url").map_or_else(|| tool.to_owned(), |u| format!("Fetch {u}")),
        ),
        "read" | "edit" | "write" | "grep" | "find" | "ls" => (
            ToolChannel::Files,
            arg("path")
                .or_else(|| arg("file_path"))
                .unwrap_or_else(|| tool.to_owned()),
        ),
        "open_pull_request" => (
            ToolChannel::Nanode,
            arg("title").map_or_else(
                || "Open a pull request".to_owned(),
                |t| format!("Pull request: {t}"),
            ),
        ),
        // A subagent (harness-pi.md, Subagents): its title is the job's.
        "run_subagent" => (
            ToolChannel::Agent,
            arg("title")
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| "Subagent".to_owned()),
        ),
        "start_thread" => (
            ToolChannel::Nanode,
            arg("title").map_or_else(|| "Start a thread".to_owned(), |t| format!("Start thread: {t}")),
        ),
        "request_approval" => (
            ToolChannel::Nanode,
            arg("summary").map_or_else(|| "Ask for approval".to_owned(), |s| format!("Approval: {s}")),
        ),
        // The screen tools (p5-tools.md); the titles carry no page text.
        "browser_open" => (
            ToolChannel::Browser,
            arg("url").map_or_else(|| "Open a page".to_owned(), |u| format!("Open {u}")),
        ),
        "browser_click" | "browser_type" => {
            let verb = if tool == "browser_click" {
                "Click"
            } else {
                "Type into"
            };
            (
                ToolChannel::Browser,
                arg("ref").map_or_else(|| verb.to_owned(), |r| format!("{verb} {r}")),
            )
        }
        "browser_press" => (
            ToolChannel::Browser,
            arg("key").map_or_else(|| "Press a key".to_owned(), |k| format!("Press {k}")),
        ),
        "browser_snapshot" => (ToolChannel::Browser, "Read the page".to_owned()),
        "browser_eval" => (ToolChannel::Browser, "Run a script in the page".to_owned()),
        "browser_screenshot" | "screen_screenshot" => {
            let channel = if tool == "browser_screenshot" {
                ToolChannel::Browser
            } else {
                ToolChannel::Pixels
            };
            let shared = args.get("share").and_then(Value::as_bool) == Some(true);
            let title = match (shared, arg("title")) {
                (true, Some(title)) => format!("Share screenshot: {title}"),
                (true, None) => "Share screenshot".to_owned(),
                (false, _) if tool == "browser_screenshot" => "Screenshot of the page".to_owned(),
                (false, _) => "Screenshot".to_owned(),
            };
            (channel, title)
        }
        "browser_close" => (ToolChannel::Browser, "Close the browser".to_owned()),
        "screen_click" | "screen_move" | "screen_scroll" => {
            let verb = match tool {
                "screen_click" => "Click",
                "screen_move" => "Move",
                _ => "Scroll",
            };
            let n = |name: &str| args.get(name).and_then(Value::as_f64).map(|v| v.round() as i64);
            match (n("x"), n("y")) {
                (Some(x), Some(y)) => (ToolChannel::Pixels, format!("{verb} at ({x}, {y})")),
                _ => (ToolChannel::Pixels, verb.to_owned()),
            }
        }
        "screen_drag" => (ToolChannel::Pixels, "Drag".to_owned()),
        "screen_type" => (ToolChannel::Pixels, "Type text".to_owned()),
        "screen_key" => (
            ToolChannel::Pixels,
            arg("keys").map_or_else(|| "Press a key".to_owned(), |k| format!("Press {k}")),
        ),
        "record_screen" => (
            ToolChannel::Nanode,
            match (arg("action").as_deref(), arg("title")) {
                (Some("start"), _) => "Start recording the screen".to_owned(),
                (_, Some(title)) => format!("Publish recording: {title}"),
                _ => "Stop recording the screen".to_owned(),
            },
        ),
        _ => (ToolChannel::Other, tool.to_owned()),
    }
}

/// The first line of `s`, at most 200 characters.
pub(super) fn one_line(s: &str) -> String {
    let line = s.lines().next().unwrap_or("");
    nanode_proto::text::cut_to_chars(line, 200).to_owned()
}

#[cfg(test)]
mod tests {
    use super::super::starts_subagent;
    use serde_json::json;

    use super::*;

    #[test]
    fn the_screen_tools_have_their_channels() {
        let cases = [
            (
                "browser_open",
                json!({"url": "http://localhost:3000/"}),
                "browser",
                "Open http://localhost:3000/",
            ),
            ("browser_click", json!({"ref": "e4"}), "browser", "Click e4"),
            (
                "screen_click",
                json!({"x": 10.4, "y": 20}),
                "pixels",
                "Click at (10, 20)",
            ),
            ("screen_screenshot", json!({}), "pixels", "Screenshot"),
            (
                "browser_screenshot",
                json!({"share": true, "title": "The board"}),
                "browser",
                "Share screenshot: The board",
            ),
            (
                "record_screen",
                json!({"action": "stop", "title": "Demo"}),
                "nanode",
                "Publish recording: Demo",
            ),
        ];
        for (tool, args, channel, title) in cases {
            let (c, t) = channel_and_title(tool, &args);
            assert_eq!((c.as_str(), t.as_str()), (channel, title), "{tool}");
        }
    }

    #[test]
    fn the_task_tools_are_on_the_shell_channel() {
        let cases = [
            ("task_start", json!({"command": "cargo test"}), "cargo test"),
            (
                "task_output",
                json!({"task_id": "t-abc234"}),
                "Output of task t-abc234",
            ),
            ("task_output", json!({}), "Background tasks"),
            ("task_stop", json!({"task_id": "t-abc234"}), "Stop task t-abc234"),
        ];
        for (tool, args, title) in cases {
            let (c, t) = channel_and_title(tool, &args);
            assert_eq!((c.as_str(), t.as_str()), ("shell", title), "{tool}");
        }
    }

    #[test]
    fn claude_codes_tools_have_their_channels() {
        let cases = [
            ("Bash", json!({"command": "make test"}), "shell", "make test"),
            ("Read", json!({"file_path": "/w/a.rs"}), "files", "/w/a.rs"),
            (
                "NotebookEdit",
                json!({"notebook_path": "/w/n.ipynb"}),
                "files",
                "/w/n.ipynb",
            ),
            ("Grep", json!({"pattern": "fn main"}), "files", "fn main"),
            (
                "Task",
                json!({"description": "Find the parser"}),
                "agent",
                "Find the parser",
            ),
            (
                "WebFetch",
                json!({"url": "https://example.com"}),
                "other",
                "Fetch https://example.com",
            ),
            ("TodoWrite", json!({}), "other", "TodoWrite"),
        ];
        for (tool, args, channel, title) in cases {
            let (c, t) = channel_and_title(tool, &args);
            assert_eq!((c.as_str(), t.as_str()), (channel, title), "{tool}");
        }
        assert!(starts_subagent("Task") && starts_subagent("run_subagent") && !starts_subagent("bash"));
    }

    #[test]
    fn a_subagent_and_a_new_thread_have_their_channels() {
        let (c, t) = channel_and_title(
            "run_subagent",
            &json!({"title": "Find the parser", "prompt": "…"}),
        );
        assert_eq!((c, t.as_str()), (ToolChannel::Agent, "Find the parser"));
        let (c, t) = channel_and_title("start_thread", &json!({"title": "Docs site"}));
        assert_eq!((c, t.as_str()), (ToolChannel::Nanode, "Start thread: Docs site"));
    }
}
