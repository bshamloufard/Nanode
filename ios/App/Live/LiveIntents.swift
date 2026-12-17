import AppIntents
import Foundation

// The activity's buttons that act without opening the app. iOS runs them in
// the app's own process, where `LiveActivityController` does the work; the
// widget only names them.

/// What a button asks for.
nonisolated enum LiveDeed: Sendable {
    case askToStop(thread: String, turn: Int)
    case keepGoing
    case stop(thread: String, turn: Int)
    case answer(thread: String, approval: String, approve: Bool)

    /// Set by the app as it launches.
    @MainActor static var perform: @MainActor (LiveDeed) async -> Void = { _ in }
}

struct AskToStopIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Stop the agent?"
    static let isDiscoverable = false
    @Parameter(title: "Thread") var thread: String
    @Parameter(title: "Turn") var turn: Int

    init() {}
    init(thread: String, turn: Int) { (self.thread, self.turn) = (thread, turn) }

    func perform() async throws -> some IntentResult {
        await LiveDeed.perform(.askToStop(thread: thread, turn: turn))
        return .result()
    }
}

struct KeepGoingIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Keep going"
    static let isDiscoverable = false

    func perform() async throws -> some IntentResult {
        await LiveDeed.perform(.keepGoing)
        return .result()
    }
}

struct StopIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Stop the agent"
    static let isDiscoverable = false
    @Parameter(title: "Thread") var thread: String
    @Parameter(title: "Turn") var turn: Int

    init() {}
    init(thread: String, turn: Int) { (self.thread, self.turn) = (thread, turn) }

    func perform() async throws -> some IntentResult {
        await LiveDeed.perform(.stop(thread: thread, turn: turn))
        return .result()
    }
}

struct DenyIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Deny"
    static let isDiscoverable = false
    @Parameter(title: "Thread") var thread: String
    @Parameter(title: "Approval") var approval: String

    init() {}
    init(thread: String, approval: String) { (self.thread, self.approval) = (thread, approval) }

    func perform() async throws -> some IntentResult {
        await LiveDeed.perform(.answer(thread: thread, approval: approval, approve: false))
        return .result()
    }
}

struct ApproveIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Approve"
    static let isDiscoverable = false
    /// Whoever picks up a locked phone can stop the agent; only its owner
    /// can let it do something.
    static let authenticationPolicy: IntentAuthenticationPolicy = .requiresLocalDeviceAuthentication
    @Parameter(title: "Thread") var thread: String
    @Parameter(title: "Approval") var approval: String

    init() {}
    init(thread: String, approval: String) { (self.thread, self.approval) = (thread, approval) }

    func perform() async throws -> some IntentResult {
        await LiveDeed.perform(.answer(thread: thread, approval: approval, approve: true))
        return .result()
    }
}
