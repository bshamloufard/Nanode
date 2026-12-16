import Foundation

// A thread's workspace (`GET …/files`) and changes (`GET …/diff`), read
// from its running machine. Nothing here is kept on disk.

/// A directory or a file of the workspace.
nonisolated enum WorkspaceListing: Sendable, Equatable {
    case directory(entries: [WorkspaceEntry], truncated: Bool)
    /// `text` is nil for a file that is not UTF-8 text.
    case file(path: String, size: String, text: String?, truncated: Bool)
}

nonisolated struct WorkspaceEntry: Identifiable, Sendable, Equatable {
    var name: String
    var kind: WorkspaceEntryKind
    /// "12 KB"; nil for a directory.
    var size: String?
    var id: String { name }
}

nonisolated enum WorkspaceEntryKind: Sendable, Hashable {
    case file, directory, symlink, other
}

/// Why the workspace could not be read.
nonisolated enum WorkspaceProblem: Error, Sendable, Equatable {
    /// 409 `thread_not_active`.
    case asleep
    /// 404 `path_not_found`: go up a directory.
    case notFound
    /// 503: the machine did not answer in time.
    case unavailable
    /// No network.
    case offline
    case other(String)

    var text: String {
        switch self {
        case .asleep: "The machine isn't running. Send a message to wake it."
        case .notFound: "That is no longer there."
        case .unavailable: "The machine did not answer in time. Try again."
        case .offline: "Can't reach the server."
        case .other(let message): message
        }
    }
}

/// One repository's changes against the commit the work branched from.
nonisolated struct RepoDiffState: Identifiable, Sendable, Equatable {
    /// The repository's directory in the workspace.
    var path: String
    /// The base commit, shortened.
    var base: String
    var files: [FileDiffState]
    /// As git wrote it, to copy.
    var text: String
    /// The diff was cut at 1 MiB.
    var truncated: Bool
    var id: String { path }
}

nonisolated extension [RepoDiffState] {
    /// Every changed file, named with its repository's directory when
    /// there is more than one.
    var files: [FileDiffState] {
        flatMap { repo in
            repo.files.map { file in
                var file = file
                if count > 1 { file.change.path = "\(repo.path)/\(file.change.path)" }
                return file
            }
        }
    }
}

/// A unified diff, read: its files, and what was written before the first
/// (a commit's message).
nonisolated struct DiffState: Sendable, Equatable {
    var preface: [String] = []
    var files: [FileDiffState] = []
}

/// What changed in one file.
nonisolated struct FileDiffState: Sendable, Equatable {
    var change: FileChangeState
    /// What became of the file itself: "new", "was upload.js".
    var notes: [String] = []
    private(set) var lines: [DiffLine] = []

    init(path: String) {
        change = FileChangeState(path: path, added: 0, removed: 0)
    }

    mutating func add(_ text: String, _ kind: DiffLineKind) {
        lines.append(DiffLine(text: text, kind: kind))
        if kind == .added { change.added += 1 } else if kind == .removed { change.removed += 1 }
    }
}

/// A file's lines added and removed, counted from the diff.
nonisolated struct FileChangeState: Identifiable, Sendable, Equatable {
    var path: String
    var added: Int
    var removed: Int
    var id: String { path }
}

nonisolated extension [FileChangeState] {
    var added: Int { reduce(0) { $0 + $1.added } }
    var removed: Int { reduce(0) { $0 + $1.removed } }
}

nonisolated struct DiffLine: Sendable, Equatable {
    var text: String
    var kind: DiffLineKind
}

nonisolated enum DiffLineKind: Sendable, Hashable {
    /// Where the lines after it are: "Line 40".
    case hunk
    case added
    case removed
    case context
}

/// The timeline's "Changes" card: what had changed as a turn ended. It is
/// read once, while the thread is awake and the turn is its last, and it
/// is what the card opens: by then the machine may have paused.
nonisolated struct ChangesState: Identifiable, Sendable, Equatable {
    /// The turn end's id: read at most once per turn end.
    var id: String
    /// With at least one file: a turn that changed nothing has no card.
    var repos: [RepoDiffState]

    var files: [FileChangeState] { repos.files.map(\.change) }
}

/// Reading the workspace. The UI keeps its own navigation.
struct WorkspaceActions {
    var list: @MainActor (_ threadID: String, _ path: String) async -> Result<WorkspaceListing, WorkspaceProblem>
    /// Can take more than 90 seconds on a large workspace.
    var diff: @MainActor (_ threadID: String) async -> Result<[RepoDiffState], WorkspaceProblem>

    static let none = WorkspaceActions(
        list: { _, _ in .failure(.unavailable) }, diff: { _ in .failure(.unavailable) })
}
