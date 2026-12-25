import Foundation

/// What a beat of the work opens to: the thing itself, in the form it is
/// best read in. A diff for an edit, the file for a read, the command and
/// what it printed for a run. Only what the call and its answer hold.
nonisolated enum StepEvidence: Sendable, Equatable {
    /// A thought, in Markdown.
    case prose(String)
    /// What edits took out and put in.
    case diff(path: String, changes: [TextChange])
    /// A file's text, or a part of it that starts at `firstLine`.
    case file(path: String, text: String, firstLine: Int)
    /// A command and what it printed; nil while it has printed nothing.
    case run(command: String, note: String?, output: String?)
    /// Anything else: what was asked, and the answer.
    case answer(facts: [Fact], output: String?)

    struct Fact: Sendable, Equatable {
        var label: String
        var value: String
        var mono = true
    }

    init(_ part: WorkPart) {
        switch part {
        case .thought(let thought): self = .prose(thought.text)
        case .step(let step): self.init(step)
        }
    }

    /// Every edit of one file reads as one diff; anything else is told a
    /// part at a time.
    static func all(of parts: [WorkPart]) -> [StepEvidence] {
        var path: String?
        var changes: [TextChange] = []
        for part in parts {
            guard parts.count > 1, case .step(let step) = part, step.status != .error,
                case .edit(let file, let these) = step.action, path == nil || path == file
            else {
                return parts.map(StepEvidence.init)
            }
            path = file
            changes += these
        }
        return path.map { [.diff(path: $0, changes: changes)] } ?? []
    }

    private init(_ step: StepState) {
        let output = step.output
        // What went wrong is what the answer says, whatever was asked.
        let failed = step.status == .error
        switch step.action {
        case .shell(let command, let note): self = .run(command: command, note: note, output: output)
        case .startTask(_, let command): self = .run(command: command, note: nil, output: output)
        case .edit(let path, let changes) where !failed && !changes.isEmpty:
            self = .diff(path: path, changes: changes)
        case .write(let path, let text) where !failed:
            self = .file(path: path, text: text, firstLine: 1)
        case .read(let path) where !failed && output != nil:
            let (text, firstLine) = Self.withoutNumbers(output ?? "")
            self = .file(path: path, text: text, firstLine: firstLine)
        default: self = .answer(facts: Self.facts(step.action), output: output)
        }
    }

    /// What was asked, where the step's own words do not say all of it.
    private static func facts(_ action: StepAction) -> [Fact] {
        func fact(_ label: String, _ value: String?, mono: Bool = true) -> [Fact] {
            guard let value, !value.isEmpty else { return [] }
            return [Fact(label: label, value: value, mono: mono)]
        }
        switch action {
        case .read(let path), .list(let path), .edit(let path, _), .write(let path, _): return fact("Path", path)
        case .search(let pattern, let path): return fact("Looked for", pattern) + fact("In", path)
        case .find(let pattern): return fact("Looked for", pattern)
        case .openPage(let url), .fetch(let url): return fact("Address", url)
        case .searchWeb(let query): return fact("Looked for", query, mono: false)
        case .page(.click(let element)), .page(.type(let element)): return fact("Element", element, mono: false)
        case .page(.press(let key)), .screen(.press(let key)): return fact("Key", key)
        case .saveSetup(let command): return fact("Command", command)
        case .other(_, let input): return fact("Asked", input)
        case .record(_, let title), .readTask(let title), .stopTask(let title), .pullRequest(let title),
            .startThread(let title), .ask(let title):
            return fact("About", title, mono: false)
        default: return []
        }
    }

    /// Claude Code's Read numbers the lines it answers with ("    12→let x");
    /// the page numbers them itself.
    static func withoutNumbers(_ output: String) -> (text: String, firstLine: Int) {
        let lines = output.split(separator: "\n", omittingEmptySubsequences: false)
        guard let first = lines.first.flatMap(numbered) else { return (output, 1) }
        var kept: [Substring] = []
        kept.reserveCapacity(lines.count)
        for line in lines {
            if let (_, text) = numbered(line) { kept.append(text) } else { kept.append(line) }
        }
        return (kept.joined(separator: "\n"), first.number)
    }

    private static func numbered(_ line: Substring) -> (number: Int, text: Substring)? {
        let digits = line.drop { $0 == " " }
        guard let end = digits.firstIndex(where: { !$0.isASCII || !$0.isNumber }), end > digits.startIndex,
            digits[end] == "→" || digits[end] == "\t", let number = Int(digits[..<end])
        else { return nil }
        return (number, digits[digits.index(after: end)...])
    }
}
