import Foundation
import NanodeProto

/// A tool call as the app's own ``StepAction``: the one place that knows
/// what the harnesses call their tools and their fields (Pi and Nanode's
/// tools in lower case, Claude Code's in title case; `docs/contracts/`).
///
/// It only picks fields out. A field that is missing or of another type is
/// as if it were not there, and a call that then says nothing is `.other`
/// with the title the machine gave it.
nonisolated extension StepAction {
    init(_ call: ToolCall, title: String) {
        let input = call.input
        func text(_ keys: String...) -> String? {
            for key in keys {
                if case .string(let value)? = input[key], !value.isEmpty { return value }
            }
            return nil
        }
        var other: StepAction { .other(title: title.isEmpty ? call.tool : title, input: Self.plain(input)) }

        switch call.tool {
        case "bash", "Bash":
            guard let command = text("command", "cmd") else { self = other; return }
            self = .shell(command: command, note: text("description"))
        case "task_start":
            self = .startTask(title: text("title"), command: text("command") ?? "")
        case "task_output", "BashOutput": self = .readTask(title: nil)
        case "task_stop", "KillShell": self = .stopTask(title: nil)

        case "read", "Read":
            guard let path = text("path", "file_path") else { self = other; return }
            self = .read(path: path)
        case "ls", "LS": self = .list(path: text("path") ?? ".")
        case "grep", "Grep":
            guard let pattern = text("pattern") else { self = other; return }
            self = .search(pattern: pattern, path: text("path", "glob"))
        case "find", "Glob":
            guard let pattern = text("pattern", "path") else { self = other; return }
            self = .find(pattern: pattern)
        case "edit", "Edit", "MultiEdit", "NotebookEdit":
            guard let path = text("path", "file_path", "notebook_path") else { self = other; return }
            self = .edit(path: path, changes: Self.changes(input))
        case "write", "Write":
            guard let path = text("path", "file_path") else { self = other; return }
            self = .write(path: path, text: text("content") ?? "")

        case "browser_open":
            guard let url = text("url") else { self = other; return }
            self = .openPage(url: url)
        case "browser_click": self = .page(.click(text("element")))
        case "browser_type": self = .page(.type(text("element")))
        case "browser_press": self = .page(.press(text("key")))
        case "browser_snapshot": self = .page(.read)
        case "browser_eval": self = .page(.script)
        case "browser_screenshot": self = .page(.screenshot)
        case "browser_close": self = .page(.close)

        case "screen_screenshot": self = .screen(.look)
        case "screen_click": self = .screen(.click)
        case "screen_move": self = .screen(.move)
        case "screen_scroll": self = .screen(.scroll)
        case "screen_drag": self = .screen(.drag)
        case "screen_type": self = .screen(.type)
        case "screen_key": self = .screen(.press(text("keys", "key")))
        case "screen_accessibility_tree": self = .screen(.read)
        case "record_screen": self = .record(starts: text("action") == "start", title: text("title"))

        case "WebFetch":
            guard let url = text("url") else { self = other; return }
            self = .fetch(url: url)
        case "WebSearch":
            guard let query = text("query") else { self = other; return }
            self = .searchWeb(query: query)

        case "TodoWrite", "todo_write": self = .updatePlan
        case "record_setup_step": self = .saveSetup(command: text("command"))
        case "open_pull_request": self = .pullRequest(title: text("title"))
        case "request_approval": self = .ask(summary: text("summary"))
        case "start_thread": self = .startThread(title: text("title"))
        default: self = other
        }
    }

    /// One edit, or the list a call carries (`edits`), under either
    /// harness's names.
    private static func changes(_ input: JSONValue) -> [TextChange] {
        func change(_ value: JSONValue) -> TextChange? {
            let old = value["oldText"]?.stringValue ?? value["old_string"]?.stringValue
            let new =
                value["newText"]?.stringValue ?? value["new_string"]?.stringValue ?? value["new_source"]?.stringValue
            if old == nil && new == nil { return nil }
            return TextChange(old: old ?? "", new: new ?? "")
        }
        if case .array(let edits)? = input["edits"] { return edits.compactMap(change) }
        return change(input).map { [$0] } ?? []
    }

    /// An input to look at as it was given: one field a line.
    private static func plain(_ input: JSONValue) -> String? {
        switch input {
        case .null: return nil
        case .string(let text): return text.isEmpty ? nil : text
        case .object(let fields):
            let lines = fields.keys.sorted().map { key in "\(key): \(Self.compact(fields[key] ?? .null))" }
            return lines.isEmpty ? nil : lines.joined(separator: "\n")
        default: return Self.compact(input)
        }
    }

    private static func compact(_ value: JSONValue) -> String {
        if case .string(let text) = value { return text }
        guard let data = try? JSONEncoder().encode(value) else { return "" }
        return String(decoding: data, as: UTF8.self)
    }
}

nonisolated extension StepAction {
    /// The call in one raw line, for where the machine itself is shown:
    /// the command, the path, the address.
    var raw: String? {
        switch self {
        case .shell(let command, _), .startTask(_, let command): command.isEmpty ? nil : command
        case .read(let path), .list(let path), .edit(let path, _), .write(let path, _): path
        case .search(let pattern, _), .find(let pattern): pattern
        case .openPage(let url), .fetch(let url): url
        case .searchWeb(let query): query
        case .other(let title, _): title
        default: nil
        }
    }
}
