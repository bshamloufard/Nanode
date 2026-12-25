import Foundation
import NanodeProto
import NanodeSync

/// A message the device has accepted from the user and the server has not
/// acknowledged yet (an outbox row).
nonisolated struct PendingSend: Sendable, Hashable {
    var clientMsgID: String
    var text: String
    var isSteer: Bool
    /// Why it was refused, when it was and that will not change.
    var failure: String?
}

/// A model and effort the user picked here, shown over the thread's own
/// until the thread holds the server's answer to it.
nonisolated struct ModelChange: Sendable, Hashable {
    var model: String
    /// Nil runs the model at its default.
    var effort: String?
    /// The answer's `rev`, once it came.
    var answeredRev: Int64?
}

/// Everything the thread screen is drawn from, gathered by the live model.
nonisolated struct ThreadInputs: Sendable {
    var threadID: String
    var thread: NanodeThread?
    var timeline: ThreadTimeline
    /// The engine's held text for open items: item id, then delta kind.
    var streaming: [String: [DeltaKind: String]]
    var pending: [PendingSend]
    var connection: ConnectionStatus
    var isLoadingOlder: Bool
    var hasOlder: Bool
    /// They were asked for and did not come.
    var olderFailed = false
    /// Pending approvals the user has already answered here, and whether
    /// they approved: the card stops offering buttons until the log says
    /// how it ended.
    var answeredApprovals: [String: Bool] = [:]
    /// Stored artifacts the server answered 404 `artifact_not_found` for.
    var expiredArtifacts: Set<String> = []
    /// Thumbnails made on this phone, by artifact id.
    var thumbnails: [String: URL] = [:]
    /// The user's "Shut down when paused for", when the account is known.
    var shutsDownAfterSecs: Int64?
    /// What `GET /v1/models` lists, in the picker's order.
    var models: [ModelChoice] = []
    var modelChange: ModelChange?
    /// The thread's background tasks, as the engine holds them.
    var tasks: [BackgroundTask] = []
    /// What the task watcher has seen of each running task, by task id.
    var taskSamples: [String: TaskSample] = [:]
    /// The thread list, for the threads this one started and the one that
    /// started it: their rows are drawn as the sidebar draws them.
    var threads: [NanodeThread] = []
    /// Threads known to have an approval waiting, as the sidebar has them.
    var needsDecision: Set<String> = []
}
