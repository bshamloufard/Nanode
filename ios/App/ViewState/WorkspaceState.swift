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
    var files: [FileChangeState]
    var lines: [DiffLine]
    /// The diff was cut at 1 MiB.
    var truncated: Bool
    var id: String { path }
}

/// A file's lines added and removed, counted from the diff.
nonisolated struct FileChangeState: Identifiable, Sendable, Equatable {
    var path: String
    var added: Int
    var removed: Int
    var id: String { path }
}

nonisolated struct DiffLine: Identifiable, Sendable, Equatable {
    var id: Int
    var text: String
    var kind: DiffLineKind
}

nonisolated enum DiffLineKind: Sendable, Hashable {
    /// `diff --git`, `index`, `---`, `+++` and the like.
    case header
    /// `@@ … @@`.
    case hunk
    case added
    case removed
    case context
}

/// The timeline's "Changes" card, after the latest turn of an awake thread.
nonisolated struct ChangesState: Identifiable, Sendable, Equatable {
    /// The turn end's id: read at most once per turn end.
    var id: String
    /// Nil until read; the card shows nothing meanwhile (and nothing if
    /// the read fails or finds no change).
    var files: [FileChangeState]?
}

/// Reading the workspace. The UI keeps its own navigation.
struct WorkspaceActions {
    var list: @MainActor (_ threadID: String, _ path: String) async -> Result<WorkspaceListing, WorkspaceProblem>
    /// Can take more than 90 seconds on a large workspace.
    var diff: @MainActor (_ threadID: String) async -> Result<[RepoDiffState], WorkspaceProblem>

    static let none = WorkspaceActions(
        list: { _, _ in .failure(.unavailable) }, diff: { _ in .failure(.unavailable) })
}
