import Foundation
import NanodeProto

// The settings sheet and its pages: the model providers and the accounts
// that run them, machines, secrets, usage, notifications,
// password and security. Values in, closures out, like the rest.

/// The pages Settings opens, from its first page or from elsewhere (a
/// model the user cannot run yet).
nonisolated enum SettingsPage: Hashable, Sendable {
    /// A model provider: its plan and the user's key.
    case provider(ModelProvider)
    case machines
    case secrets
    case github
    /// This month's spend, the budgets, and each thread's share.
    case usage
    case notifications
    case security
    case deleteAccount
}

/// The settings sheet.
nonisolated struct SettingsState: Sendable, Equatable {
    var email: String
    /// The control plane's URL, shown monospaced.
    var server: String
    /// "0.1.0 (1)".
    var version: String
    /// The account's settings as shown (the server's, with changes not yet
    /// answered laid over them). Nil until `GET /v1/me` or the cache has them.
    var values: SettingsValues?
    /// The models the default-model picker offers.
    var models: [ModelChoice]
    /// Per setting: the message under it (a range, a refusal).
    var errors: [SettingField: String]
    /// Settings with a change on its way to the server.
    var saving: Set<SettingField>
    var notifications: NotificationPermission
    var usage: UsageState
    var github: GitHubState
    var secrets: SecretsState
    /// The providers and the user's accounts with them.
    var modelAccounts: ModelAccountsState

    init(email: String, server: String, version: String) {
        self.email = email
        self.server = server
        self.version = version
        values = nil
        models = []
        errors = [:]
        saving = []
        notifications = .unknown
        usage = UsageState()
        github = GitHubState()
        secrets = SecretsState()
        modelAccounts = ModelAccountsState()
    }

    /// The default model as the first page names it, when it can run.
    var defaultModelName: String? {
        guard let id = values?.defaultModelID, let model = models.first(where: { $0.id == id }), model.available
        else { return nil }
        return model.name
    }
}

/// `GET /v1/me`'s settings and limits, as the sheet shows them. Money is
/// in micro-dollars and times in seconds, integers as the server has them.
nonisolated struct SettingsValues: Sendable, Equatable {
    var idleToWarmSecs: Int64
    var warmToColdSecs: Int64
    var maxActiveThreads: Int
    /// `limits.max_active_threads`: the most "threads running at once" may be.
    var maxActiveThreadsLimit: Int
    var maxTurnSecs: Int64
    /// 0 is no budget.
    var threadBudgetMicros: Int64
    /// 0 is no budget.
    var monthlyBudgetMicros: Int64
    var defaultModelID: String
    var notifyTurnDone: Bool
    var notifyNeedsInput: Bool
    var notifyArtifact: Bool
    /// `limits.deletes_sign_in`: deleting the account also deletes the sign-in.
    var deletesSignIn: Bool
}

/// One setting, for errors and the saving mark.
nonisolated enum SettingField: Sendable, Hashable {
    case idleToWarm, warmToCold, maxActiveThreads, maxTurn, threadBudget, monthlyBudget, defaultModel
    case notifyTurnDone, notifyNeedsInput, notifyArtifact
}

/// One change the user made. The model sends only that key.
nonisolated enum SettingChange: Sendable, Hashable {
    case idleToWarm(secs: Int64)
    case warmToCold(secs: Int64)
    case maxActiveThreads(Int)
    case maxTurn(secs: Int64)
    case threadBudget(micros: Int64)
    case monthlyBudget(micros: Int64)
    case defaultModel(id: String)
    case notifyTurnDone(Bool)
    case notifyNeedsInput(Bool)
    case notifyArtifact(Bool)

    var field: SettingField {
        switch self {
        case .idleToWarm: .idleToWarm
        case .warmToCold: .warmToCold
        case .maxActiveThreads: .maxActiveThreads
        case .maxTurn: .maxTurn
        case .threadBudget: .threadBudget
        case .monthlyBudget: .monthlyBudget
        case .defaultModel: .defaultModel
        case .notifyTurnDone: .notifyTurnDone
        case .notifyNeedsInput: .notifyNeedsInput
        case .notifyArtifact: .notifyArtifact
        }
    }
}

/// The settings' ranges (handoff section 6, Settings), for the editors and
/// for the message that names the range.
nonisolated enum SettingRanges {
    static let idleToWarm: ClosedRange<Int64> = 60...86_400
    static let warmToCold: ClosedRange<Int64> = 3_600...2_592_000
    static let maxTurn: ClosedRange<Int64> = 300...86_400

    static func text(_ field: SettingField, limit: Int) -> String {
        switch field {
        case .idleToWarm: "Between 1 minute and 24 hours"
        case .warmToCold: "Between 1 hour and 30 days"
        case .maxTurn: "Between 5 minutes and 24 hours"
        case .maxActiveThreads: limit <= 1 ? "Only 1 on this server" : "Between 1 and \(limit)"
        case .threadBudget, .monthlyBudget: "$0 or more (0 is no budget)"
        default: ""
        }
    }
}

/// The system's notification permission for the app.
nonisolated enum NotificationPermission: Sendable, Hashable {
    case unknown
    /// Never asked: the app asks when the user first sends a message.
    case notAsked
    case allowed
    /// Turned off in the system's settings: only the user can turn it on there.
    case denied
}

/// The settings' actions.
struct SettingsActions {
    /// One setting changed: sent alone, shown at once, put back on refusal.
    var change: @MainActor (SettingChange) -> Void
    /// Read the month's usage again.
    var refreshUsage: @MainActor () -> Void
    /// Ask for notification permission (when never asked).
    var requestNotifications: @MainActor () -> Void
    /// Read the permission again (back from the system's settings).
    var refreshNotifications: @MainActor () -> Void
    var github: GitHubActions
    var secrets: SecretsActions
    var modelAccounts: ModelAccountActions
    /// Checks the old password, then sets the new one. Answers an error to
    /// show, or nil when changed.
    var changePassword: @MainActor (_ old: String, _ new: String) async -> String?
    /// `DELETE /v1/me` after a fresh sign-in token, then sign out here.
    /// Answers an error to show, or nil when the deletion started.
    var deleteAccount: @MainActor () async -> String?

    static let none = SettingsActions(
        change: { _ in }, refreshUsage: {}, requestNotifications: {}, refreshNotifications: {},
        github: .none, secrets: .none, modelAccounts: .none, changePassword: { _, _ in nil },
        deleteAccount: { nil })
}
