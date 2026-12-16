import Foundation

/// One row of a thread's timeline. Ids must be stable across updates (an
/// agent message keeps its id while its text grows) so only the changed row
/// is laid out again.
nonisolated enum TimelineEntry: Identifiable, Sendable, Equatable {
    case userMessage(UserMessageState)
    case trigger(TriggerState)
    case reasoning(ReasoningState)
    case agentText(AgentTextState)
    case steps(StepsState)
    case approval(ApprovalState)
    case artifact(ArtifactState)
    case notice(NoticeState)
    case quiet(QuietState)
    case turnEnd(TurnEndState)
    /// The files the turn changed (an awake thread's latest turn only).
    case changes(ChangesState)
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
        case .reasoning(let s): "reasoning:\(s.id)"
        case .agentText(let s): "text:\(s.id)"
        case .steps(let s): "steps:\(s.id)"
        case .approval(let s): "approval:\(s.id)"
        case .artifact(let s): "artifact:\(s.id)"
        case .notice(let s): "notice:\(s.id)"
        case .quiet(let s): "quiet:\(s.id)"
        case .turnEnd(let s): "turnEnd:\(s.id)"
        case .changes(let s): "changes:\(s.id)"
        case .agents(let s): "agents:\(s.id)"
        case .taskMoment(let s): "task:\(s.id)"
        case .startedThread(let s): "started:\(s.id)"
        }
    }
}

/// What became of an input (a message or a trigger).
nonisolated enum InputFate: Sendable, Hashable {
    /// It started a turn or was taken into one.
    case taken
    /// Queued: "Waiting for the agent".
    case waiting
    /// Queued while the thread sleeps: "Will be delivered when the thread wakes".
    case waitingForWake
    /// Dropped; `reason` is shown ("You cancelled it", "The turn closed").
    case cancelled(reason: String)
}

nonisolated struct UserMessageState: Identifiable, Sendable, Equatable {
    var id: String
    var text: String
    /// Sent as a steer: gets a small mark.
    var isSteer: Bool
    var fate: InputFate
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
    var fate: InputFate
}

/// The agent's reasoning summary: "Thinking" while it streams, a collapsed
/// "Thought" after.
nonisolated struct ReasoningState: Identifiable, Sendable, Equatable {
    var id: String
    var text: String
    var streaming: Bool
    /// "4s", shown as "Thought 4s".
    var durationText: String?
}

/// The agent's own words, streamed. Rendered as inline Markdown.
nonisolated struct AgentTextState: Identifiable, Sendable, Equatable {
    var id: String
    var text: String
    var streaming: Bool
}

/// A run of tool calls, shown as one Steps card.
nonisolated struct StepsState: Identifiable, Sendable, Equatable {
    var id: String
    var steps: [StepState]
}

nonisolated struct StepState: Identifiable, Sendable, Equatable {
    var id: String
    var title: String
    var status: StepStatus
    /// The command or input, monospaced, shown when expanded.
    var detail: String?
    /// The tail of the output, monospaced, shown when expanded.
    var output: String?
    /// The output was cut: the UI says so above the tail.
    var outputTruncated: Bool
    /// "1.2s", "41s".
    var durationText: String?
    var exitCode: Int?
    /// The terminal the command ran in (for "open in terminal", later).
    var terminalID: String?
    /// The background task this step started (for "open output").
    var taskID: String? = nil
    var tool: String? = nil
    var category: WorkCategory = .other
}

nonisolated enum StepStatus: Sendable, Hashable {
    case running
    case ok
    case error
    case interrupted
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
    var resolution: ApprovalResolution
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
    var isMachineRest = false
}

nonisolated enum ApprovalResolution: Sendable, Hashable {
    case pending
    case approved
    case denied
    /// "the turn closed", "a policy", "time ran out".
    case cancelled(by: String)
}

nonisolated struct ArtifactState: Identifiable, Sendable, Equatable {
    var id: String
    var kind: ArtifactKind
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

    /// A screenshot or a recording: its card shows the picture.
    var isMedia: Bool { kind == .screenshot || kind == .video }
}

nonisolated enum ArtifactKind: Sendable, Hashable {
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
    var level: NoticeLevel
    var text: String
}

nonisolated enum NoticeLevel: Sendable, Hashable {
    case info
    case warning
    case error
}

/// A quiet one-line entry: a state change, a push, a restore.
nonisolated struct QuietState: Identifiable, Sendable, Equatable {
    var id: String
    var text: String
    /// Set for lines made of identifiers ("pushed main in acme/web abc123→def456").
    var mono: Bool
    var isMachineRest = false
}

/// How a turn ended.
nonisolated struct TurnEndState: Identifiable, Sendable, Equatable {
    var id: String
    var outcome: TurnOutcome
    /// "2m 4s · $0.38", optional.
    var detail: String?
}

nonisolated enum TurnOutcome: Sendable, Hashable {
    case completed
    /// "Stopped by you", "Stopped: turn limit reached".
    case stopped(reason: String)
    case failed(message: String)
}

/// Compact enough to read while a group is folded. Count all exceptions,
/// including simultaneous failures and interruptions.
nonisolated extension Collection where Element == StepStatus {
    var workSummary: String {
        let running = count { $0 == .running }
        let failed = count { $0 == .error }
        let stopped = count { $0 == .interrupted }
        var parts = [String]()
        if running > 0 { parts.append("\(running) running") }
        if failed > 0 { parts.append("\(failed) failed") }
        if stopped > 0 { parts.append("\(stopped) interrupted") }
        return parts.isEmpty ? "Done" : parts.joined(separator: " · ")
    }
}
