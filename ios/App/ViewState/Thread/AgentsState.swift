import Foundation

/// The subagents one message of the agent started.
nonisolated struct AgentsState: Identifiable, Sendable, Equatable {
    var id: String
    /// In the order the agent called them. Never reordered.
    var agents: [AgentState]

    var working: Int { agents.count { $0.status == .running } }
}

/// One subagent: a row of the timeline, and its sheet.
nonisolated struct AgentState: Identifiable, Sendable, Equatable {
    /// The id of the `run_subagent` call.
    var id: String
    var title: String
    /// It started from a copy of the thread's context.
    var forked: Bool
    var status: StepStatus
    /// What it was asked to do.
    var prompt: String?
    /// Its tool calls, in order.
    var steps: [StepState]
    /// Its last message, or why it failed, once it has ended.
    var result: String?
    var startedAt: Date?
    /// "41s", once it has ended.
    var durationText: String?
}
