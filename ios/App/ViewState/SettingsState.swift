import Foundation
import NanodeProto

// The settings sheet and its pages: models and the accounts that run them,
// machines, secrets, plugins, spending, notifications, password and
// security. Values in, closures out, like the rest.

/// The pages Settings opens, from its first page or from elsewhere (the
/// new-thread screen's "Link GitHub", a model the user cannot run yet).
nonisolated enum SettingsPage: Hashable, Sendable {
    case models
    case machines
    case secrets
    case plugins
    case github
    case spending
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

// MARK: Usage

/// This month's usage.
nonisolated struct UsageState: Sendable, Equatable {
    /// "December 2026".
    var period: String = ""
    var total: UsageFigures?
    /// Threads that still exist, most spent first.
    var threads: [ThreadUsageRow] = []
    var isLoading = false
    /// The last read failed; `total` (if any) is the cached answer.
    var failed = false
}

/// One usage line's figures, formatted.
nonisolated struct UsageFigures: Sendable, Equatable {
    /// "$12.40": model and machine together.
    var cost: String
    var modelCost: String
    var machineCost: String
    /// "1.2M tokens".
    var tokens: String
    /// "3h 12m".
    var machineTime: String
    /// "1.4 GB".
    var stored: String
}

nonisolated struct ThreadUsageRow: Identifiable, Sendable, Equatable {
    var id: String
    var title: String
    var figures: UsageFigures
}

// MARK: GitHub

/// The GitHub page: the linked account, its repositories, and linking.
nonisolated struct GitHubState: Sendable, Equatable {
    /// The linked GitHub account; nil when nothing is linked.
    var login: String?
    var installations: [GitHubInstallationState] = []
    /// Whether any answer (fresh or cached) is known.
    var known = false
    var isRefreshing = false
    /// The last refresh failed: the list shown is the cached one.
    var showingCached = false
    var linking = GitHubLinkingState()

    var repoCount: Int { installations.reduce(0) { $0 + $1.repos.count } }
}

nonisolated struct GitHubInstallationState: Identifiable, Sendable, Equatable {
    var id: String
    /// The GitHub user or organisation the App is installed on.
    var account: String
    var repos: [RepoChoice]
}

/// A linking the app started.
nonisolated struct GitHubLinkingState: Sendable, Equatable {
    var phase: GitHubLinkingPhase = .idle
    /// A line under the buttons: what went wrong, or what to do next.
    var message: String?
    /// The message is an error (red) rather than guidance.
    var messageIsError = false
    /// Linking is not configured on this server (503): no buttons.
    var unavailable = false
    /// A 429's wait: the buttons come back after it.
    var waitUntil: Date?
}

nonisolated enum GitHubLinkingPhase: Sendable, Hashable {
    case idle
    /// Asking the server for the linking addresses.
    case starting
    /// The system's sign-in sheet is open.
    case browser
    /// The sheet closed without handing back a code, and the linking is
    /// still good: the page may offer the paste field.
    case waitingForCode
    /// Sending the code.
    case sending
}

/// Which address linking opens.
nonisolated enum GitHubLinkTarget: Sendable, Hashable {
    /// Install Nanode's GitHub App, or add repositories to it.
    case install
    /// The App is already installed: read again which repositories the user reaches.
    case authorize
}

// MARK: Secrets

nonisolated struct SecretsState: Sendable, Equatable {
    var secrets: [SecretRowState] = []
    /// Whether the list has been read once.
    var loaded = false
    var isLoading = false
    /// The server has no encryption key: secrets are not available.
    var unavailable = false
    /// The last read failed.
    var error: String?
    static let maxCount = 100
}

nonisolated struct SecretRowState: Identifiable, Sendable, Equatable {
    var name: String
    /// "Updated 3 days ago".
    var updated: String
    var id: String { name }
}

// MARK: Model accounts

/// The Models page's providers (client-protocol.md, Model accounts).
nonisolated struct ModelAccountsState: Sendable, Equatable {
    var providers: [ProviderState] = []
    /// Whether any answer (fresh or cached) is known.
    var known = false
    var isLoading = false
    /// The server has no encryption key: only its own key can run models.
    var unavailable = false
    /// The last read failed (the list shown, if any, is the cached one).
    var error: String?
    var chatgpt = ChatGPTSignInState()

    /// How many providers the user has an account with.
    var connectedCount: Int { providers.filter { $0.account != nil }.count }
}

/// One provider on the Models page.
nonisolated struct ProviderState: Identifiable, Sendable, Equatable {
    var id: ModelProvider
    /// "Anthropic", "OpenAI".
    var name: String
    /// The ways the server lets the user connect, in the order to offer them.
    var methods: [ModelAccountKind]
    /// The server runs this provider for users with no account of their own.
    var serverKey: Bool
    var account: ProviderAccountState?
    /// The user's Claude plan, run by Claude Code (Anthropic only; decision 0032).
    var claudePlan: ClaudePlanState?
    /// A key being checked, or a disconnect on its way.
    var busy = false

    var offersChatGPT: Bool { methods.contains(.chatgpt) }
    var offersAPIKey: Bool { methods.contains(.apiKey) }
    var offersClaudePlan: Bool { methods.contains(.claudePlan) }
    /// The page shows a Claude plan card: offered, or still connected after
    /// the server stopped offering it (so it can be removed).
    var hasPlanCard: Bool { offersClaudePlan || claudePlan != nil }
}

/// A Claude plan as the page names it.
nonisolated struct ClaudePlanState: Sendable, Equatable {
    var status: ClaudePlanStatus
    /// "Connected 3 days ago".
    var connected: String
    /// "Resets at 3:45 PM", while the plan is used up.
    var resets: String?
}

/// The user's account with one provider, as the page names it.
nonisolated struct ProviderAccountState: Sendable, Equatable {
    var kind: ModelAccountKind
    /// "sk-ant-api03…a1b2", "maya@example.com".
    var label: String
    /// "ChatGPT Plus", for a plan sign-in when OpenAI names the plan.
    var plan: String?
    /// "Connected 3 days ago".
    var connected: String
    /// The provider stopped accepting it: connect again.
    var needsSignIn: Bool
}

/// A ChatGPT sign-in the app started.
nonisolated struct ChatGPTSignInState: Sendable, Equatable {
    var phase: ChatGPTSignInPhase = .idle
    /// A line under the OpenAI card: what went wrong, or what to do next.
    var message: String?
    var messageIsError = false
    /// A 429's wait: the button comes back after it.
    var waitUntil: Date?
}

nonisolated enum ChatGPTSignInPhase: Sendable, Hashable {
    case idle
    /// Asking the server where to sign in.
    case starting
    /// The system's sign-in sheet is open on ChatGPT.
    case browser
    /// OpenAI handed the code back; the server is finishing.
    case finishing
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

struct ModelAccountActions {
    /// Read the providers again (the cached list stays meanwhile).
    var load: @MainActor () -> Void
    /// Sends the key once for the server to check and keep. Answers an
    /// error to show, or nil when connected.
    var saveKey: @MainActor (_ provider: ModelProvider, _ key: String) async -> String?
    /// Start a ChatGPT sign-in: only ever from a tap.
    var signInWithChatGPT: @MainActor () -> Void
    /// Give up the sign-in in progress.
    var cancelChatGPT: @MainActor () -> Void
    /// Forget the account (asked first by the UI).
    var disconnect: @MainActor (ModelProvider) -> Void
    /// Sends the token `claude setup-token` printed, once, to keep. Answers
    /// an error to show, or nil when connected.
    var saveClaudePlan: @MainActor (_ token: String) async -> String?
    /// Forget the Claude plan (asked first by the UI).
    var removeClaudePlan: @MainActor () -> Void

    static let none = ModelAccountActions(
        load: {}, saveKey: { _, _ in nil }, signInWithChatGPT: {}, cancelChatGPT: {}, disconnect: { _ in },
        saveClaudePlan: { _ in nil }, removeClaudePlan: {})
}

struct GitHubActions {
    /// Read the repositories again (the cached list stays meanwhile).
    var refresh: @MainActor () -> Void
    /// Start linking: only ever from a tap.
    var link: @MainActor (GitHubLinkTarget) -> Void
    /// The code the GitHub page showed, pasted on the linking page while
    /// its linking is in progress.
    var submitCode: @MainActor (_ code: String) -> Void
    /// Give up the linking in progress.
    var cancelLink: @MainActor () -> Void
    /// Forget the GitHub account (asked first by the UI).
    var unlink: @MainActor () -> Void

    static let none = GitHubActions(refresh: {}, link: { _ in }, submitCode: { _ in }, cancelLink: {}, unlink: {})
}

struct SecretsActions {
    var load: @MainActor () -> Void
    /// Sends the value once. Answers an error to show, or nil when saved.
    var save: @MainActor (_ name: String, _ value: String) async -> String?
    /// Asked first by the UI.
    var delete: @MainActor (_ name: String) -> Void

    static let none = SecretsActions(load: {}, save: { _, _ in nil }, delete: { _ in })
}
