import Foundation

/// What a thread's log has for the rows of its machine: the file read
/// last, what was edited, what ran, who helps. A row the last run has
/// nothing for keeps what an earlier one had.
nonisolated struct MachineWork: Sendable, Equatable {
    /// What was read or looked for, oldest first.
    var reads: [StepState] = []
    /// The edits, oldest first.
    var edits: [StepState] = []
    /// The lines they put in and took out.
    var added = 0
    var removed = 0
    /// The files as the turn left them, once they were read: they stand
    /// for the edits.
    var changes: ChangesState?
    /// What ran, oldest first.
    var commands: [StepState] = []
    /// The file read last: "limiter.ts".
    var lastRead: String?
    /// The last command, and what came of it: "pnpm test · 241 passed".
    var lastCommand: String?
    /// The page the browser was sent to last: "localhost:3000".
    var page: String?
    var helpers: [AgentState] = []

    /// The row the agent is on; nil while it is on none, as when it thinks.
    var here: MachineRow?
    /// What the agent is doing, for the words over the rows.
    var doing: Doing?

    enum Doing: Sendable, Hashable {
        /// Something in the browser or on the screen, in a step's words.
        case driving(String)
        /// Any other step, in its own words.
        case step(String)
        case thinking, speaking, asking
    }

    var hasChanges: Bool { changes != nil || !edits.isEmpty }

    /// Where the rows part when the agent is on none: at what came of the
    /// work.
    var rest: MachineRow {
        if hasChanges { return .changes }
        return commands.isEmpty ? .screen : .terminal
    }

    init() {}

    init(_ entries: [TimelineEntry], status: ThreadStatusState?, words: (StepState) -> StepWords = { StepWords($0) }) {
        if case .part(.step(let step))? = status?.doing { take(step, words(step)) }
        collect(entries, words)
        reads.reverse()
        edits.reverse()
        commands.reverse()
        (here, doing) = Self.now(status, words)
        if here == nil, status?.isUnderWay != true || doing == .asking { here = rest }
    }

    /// Reads back from the end. A run's end closes what has been filled:
    /// an earlier run adds nothing to it.
    private mutating func collect(_ entries: [TimelineEntry], _ words: (StepState) -> StepWords) {
        var open = Set(MachineRow.allCases)
        for entry in entries.reversed() {
            switch entry {
            case .turnEnd:
                if !reads.isEmpty { open.remove(.files) }
                if changes != nil || !edits.isEmpty { open.remove(.changes) }
                if !commands.isEmpty { open.remove(.terminal) }
                if page != nil { open.remove(.screen) }
                if !helpers.isEmpty { open.remove(.tasks) }
                if open == [.power] { return }
            case .changes(let these) where open.contains(.changes) && edits.isEmpty && changes == nil:
                changes = these
                (added, removed) = (these.files.added, these.files.removed)
            case .work(let work):
                for step in work.steps.reversed() { take(step, words(step), open) }
            case .landmark(let landmark):
                if let step = landmark.step { take(step, words(step), open) }
            case .agents(let these) where open.contains(.tasks):
                helpers = these.agents + helpers
            default: continue
            }
        }
    }

    private mutating func take(_ step: StepState, _ words: StepWords, _ open: Set<MachineRow> = Set(MachineRow.allCases)) {
        guard let row = words.kind.row, open.contains(row) else { return }
        switch row {
        case .files:
            if lastRead == nil, words.kind == .read { lastRead = words.object }
            reads.append(step)
        case .changes:
            guard words.ending != .failed else { return }
            edits.append(step)
            added += words.added
            removed += words.removed
        case .terminal:
            guard let command = step.command else { return }
            if commands.isEmpty {
                let line = command.split(separator: "\n").first.map { DisplayText.line(String($0), limit: 120) }
                lastCommand = [line, words.outcome].compactMap { $0 }.joined(separator: " · ")
            }
            commands.append(step)
        case .screen: if case .openPage = step.action, page == nil { page = Self.host(words.object) }
        case .tasks, .power: break
        }
    }

    private static func host(_ address: String) -> String {
        address.split(separator: "/").first.map(String.init) ?? address
    }

    private static func now(
        _ status: ThreadStatusState?, _ words: (StepState) -> StepWords
    ) -> (MachineRow?, Doing?) {
        guard let status else { return (nil, nil) }
        switch status.doing {
        case .speaking: return (nil, .speaking)
        case .part(.thought): return (nil, .thinking)
        case .part(.step(let step)):
            let words = StepWords(step.action), row = words.kind.row
            return (row, row == .screen ? .driving(words.now) : .step(words.now))
        case nil: break
        }
        switch status.mark {
        case .help: return (.tasks, .step(status.text))
        case .wait: return (status.taskID == nil ? nil : .tasks, .step(status.text))
        case .boot: return (.screen, nil)
        case .ask: return (nil, .asking)
        case .think: return (nil, .thinking)
        case .work, .read, .write, .look, .test, .ship: return (nil, .step(status.text))
        case .rest, .sleep, .done, .fail, .stop, .offline: return (nil, nil)
        }
    }
}

nonisolated extension StepState {
    /// What was run, for a step that ran something.
    var command: String? {
        switch action {
        case .shell(let command, _), .startTask(_, let command): command
        case .saveSetup(let command): command
        default: nil
        }
    }
}

private nonisolated extension StepKind {
    /// The row such work is seen in.
    var row: MachineRow? {
        switch self {
        case .read, .search, .web: .files
        case .edit, .create: .changes
        case .check, .command, .ship, .task: .terminal
        case .screen: .screen
        case .note: nil
        }
    }
}

nonisolated extension MachineWork {
    /// The edits as one diff, a file under its name once however often it
    /// was edited.
    var diff: DiffState {
        if let changes { return DiffState(files: changes.repos.files) }
        var files: [FileDiffState] = []
        for step in edits {
            let (path, lines): (String, [DiffLine]) = switch step.action {
            case .edit(let path, let changes): (path, LineDiff.lines(changes))
            case .write(let path, let text): (path, LineDiff.lines([TextChange(old: "", new: text)]))
            default: ("", [])
            }
            guard !lines.isEmpty else { continue }
            if let i = files.firstIndex(where: { $0.change.path == path }) {
                files[i].add("⋯", .hunk)
                for line in lines { files[i].add(line.text, line.kind) }
            } else {
                var file = FileDiffState(path: path)
                for line in lines { file.add(line.text, line.kind) }
                files.append(file)
            }
        }
        return DiffState(files: files)
    }
}
