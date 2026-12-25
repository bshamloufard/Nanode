import Foundation

/// One row of a thread's timeline. Ids must be stable across updates (an
/// agent message keeps its id while its text grows) so only the changed row
/// is laid out again.
nonisolated enum ThreadEntry: Identifiable, Sendable, Equatable {
    case userMessage(UserMessageState)
    case trigger(TriggerState)
    case agentText(AgentTextState)
    /// What the agent thought and did between two things it said.
    case work(WorkState)
    case approval(ApprovalState)
    case artifact(ArtifactState)
    case notice(NoticeState)
    /// A point the thread passes: the hour, a compaction, a push.
    case landmark(LandmarkState)
    case turnEnd(TurnEndState)
    /// The files as a turn left them, for the turns whose diff was read.
    case changes(ChangesState)
    /// Stands where they will, and has them read by coming on the page.
    case unreadChanges(turnEndID: String)
    /// The subagents one message of the agent started.
    case agents(AgentsState)
    /// A background task ended (or started with no step to say so).
    case taskMoment(TaskMomentState)
    /// A thread this thread's agent started.
    case startedThread(StartedThreadState)

    var id: String {
        switch self {
        case .userMessage(let s): "user:\(s.id)"
        case .trigger(let s): "trigger:\(s.id)"
        case .agentText(let s): "text:\(s.id)"
        case .work(let s): "work:\(s.id)"
        case .approval(let s): "approval:\(s.id)"
        case .artifact(let s): "artifact:\(s.id)"
        case .notice(let s): "notice:\(s.id)"
        case .landmark(let s): "landmark:\(s.id)"
        case .turnEnd(let s): "turnEnd:\(s.id)"
        case .changes(let s): "changes:\(s.id)"
        case .unreadChanges(let turnEndID): "unreadChanges:\(turnEndID)"
        case .agents(let s): "agents:\(s.id)"
        case .taskMoment(let s): "task:\(s.id)"
        case .startedThread(let s): "started:\(s.id)"
        }
    }
}

/// What became of an input (a message or a trigger).
nonisolated enum MessageFate: Sendable, Hashable {
    /// It started a turn or was taken into one.
    case taken
    /// On its way to a thread that is doing nothing else: what the thread
    /// says of itself ("Starting…") is about this message.
    case sent
    /// Queued behind an open turn: "Waiting for the agent".
    case waiting
    /// Queued while the thread sleeps: "Will be delivered when the thread wakes".
    case waitingForWake
    /// Dropped; `reason` says so and why ("Not delivered: you stopped the turn").
    case cancelled(reason: String)
}

nonisolated struct UserMessageState: Identifiable, Sendable, Equatable {
    /// The message's own, from before the server has it: the row is the
    /// same row once it does.
    var id: String
    var text: String
    /// Sent as a steer: gets a small mark.
    var isSteer: Bool
    var fate: MessageFate
}

/// An input that did not come from the user (CI, a schedule, a webhook).
nonisolated struct TriggerState: Identifiable, Sendable, Equatable {
    var id: String
    /// "CI", "Schedule", "Webhook", "Recovery".
    var source: String
    /// The line: "CI failed: e2e on fix/safari-flake".
    var summary: String
    /// The prompt the agent receives, collapsed; plain monospaced text.
    var prompt: String?
    /// Opened only on an explicit tap, after showing it.
    var runURL: URL?
    var fate: MessageFate
}

/// The agent's own words, streamed. Rendered as Markdown.
nonisolated struct AgentTextState: Identifiable, Sendable, Equatable {
    var id: String
    var text: String
    var streaming: Bool
}

/// An approval. Only `pushDefaultBranch` is enforced by Nanode; every other
/// kind is the agent's own request and must read as such.
nonisolated struct ApprovalState: Identifiable, Sendable, Equatable {
    var id: String
    var kind: ApprovalKind
    var summary: String
    /// Labelled rows. For a push to the default branch: repository, branch,
    /// old → new commit (shortened).
    var details: [ApprovalDetail]
    var resolution: ApprovalAnswer
    /// Nanode checks this approval against what it lets through
    /// (only `pushDefaultBranch` today).
    var enforced: Bool
}

nonisolated enum ApprovalKind: Sendable, Hashable {
    case pushDefaultBranch
    case deploy
    case spend
    case other
}

nonisolated struct ApprovalDetail: Sendable, Hashable {
    var label: String
    var value: String
    var mono: Bool
}

nonisolated enum ApprovalAnswer: Sendable, Hashable {
    case pending
    /// The user has answered and the server has not yet said so.
    case sending(approved: Bool)
    case approved
    case denied
    /// How: "by a policy", "when the turn ended".
    case cancelled(how: String)
}

nonisolated struct ArtifactState: Identifiable, Sendable, Equatable {
    var id: String
    var kind: ArtifactCardKind
    var title: String
    /// "0:42 · 3.1 MB", a host ("github.com"), a size.
    var detail: String?
    /// The bytes are gone (after 30 days): shown as "Expired", not tappable.
    var expired: Bool
    /// For linked artifacts (a pull request, a preview): the URL the UI
    /// shows before opening it outside the app. Nil for stored artifacts,
    /// which go through `ThreadActions.openArtifact`.
    var link: URL?
    /// For a screenshot or a recording: a JPEG of it on this phone, once
    /// made. The card shows its plate until then.
    var thumbnail: URL? = nil
    /// A recording's length ("0:42"), for its picture.
    var length: String? = nil

    /// A screenshot or a recording is its picture, for as long as there is
    /// one to show. The rest are a name and what opens it.
    var isPicture: Bool { !expired && (kind == .screenshot || kind == .video) }
}

nonisolated enum ArtifactCardKind: Sendable, Hashable {
    case video
    case screenshot
    case file
    case diff
    case pullRequest
    case preview
    case other
}

nonisolated struct NoticeState: Identifiable, Sendable, Equatable {
    var id: String
    var level: NoticeSeverity
    var text: String
}

nonisolated enum NoticeSeverity: Sendable, Hashable {
    case info
    case warning
    case error
}

/// A point the thread passes that is neither the user's words nor the
/// agent's: it stands in the middle of the page.
nonisolated struct LandmarkState: Identifiable, Sendable, Equatable {
    var id: String
    var kind: LandmarkKind
    /// The call that brought it here, when this is where that is told.
    var step: StepState? = nil
}

nonisolated enum LandmarkKind: Sendable, Hashable {
    /// When what follows happened, after a while of nothing: "Today 2:05 PM".
    case time(String)
    /// The agent's memory was full: it summarised the conversation and
    /// carried on from the summary. Tokens before and after.
    case compacted(before: Int64, after: Int64)
    /// What Nanode's git proxy let through: the repository, the branch,
    /// and "9f2c1ab → 4e1d0aa".
    case pushed(repo: String, branch: String, commits: String)
    /// The machine's life: "Machine paused".
    case machine(String)
}

/// How a turn ended.
nonisolated struct TurnEndState: Identifiable, Sendable, Equatable {
    var id: String
    var outcome: TurnOutcome
    /// "2m 4s · $0.38": how long it took and what it cost.
    var detail: String?
    var cost: String? = nil
}

nonisolated enum TurnOutcome: Sendable, Hashable {
    case completed
    /// "Stopped by you", "Stopped: turn limit reached".
    case stopped(reason: String)
    case failed(message: String)
}
