import Foundation
import NanodeProto

/// The model providers Settings lists (client-protocol.md, Model accounts).
nonisolated struct ModelAccountsState: Sendable, Equatable {
    var providers: [ProviderState] = []
    /// Whether any answer (fresh or cached) is known.
    var known = false
    var isLoading = false
    /// The last read failed (the list shown, if any, is the cached one).
    var error: String?
    var chatgpt = ChatGPTSignInState()

    /// How many providers the user can run: a plan or a key connected.
    var connectedCount: Int { providers.filter { $0.plan != nil || $0.key != nil }.count }
}

/// One provider, on its page in Settings: its plan first, then the user's key,
/// which runs while the plan is used up (decision 0033).
nonisolated struct ProviderState: Identifiable, Sendable, Equatable {
    var id: ModelProvider
    /// "Anthropic", "OpenAI".
    var name: String
    /// The ways the server lets the user connect, in the order to offer them.
    var methods: [ModelAccountKind]
    var plan: PlanState?
    var key: KeyState?
    /// A key being checked, or a disconnect on its way.
    var busy = false

    /// The plan this provider takes: a ChatGPT sign-in or a Claude plan.
    var planKind: ModelAccountKind? { methods.first { $0 == .chatgpt || $0 == .claudePlan } ?? plan?.kind }
    var offersAPIKey: Bool { methods.contains(.apiKey) }
    /// A key the provider still accepts.
    var hasKey: Bool { key.map { !$0.needsSignIn } ?? false }
}

/// A plan as the page names it.
nonisolated struct PlanState: Sendable, Equatable {
    var kind: ModelAccountKind
    var status: PlanStatus
    /// "maya@example.com" for a ChatGPT sign-in.
    var label: String?
    /// "ChatGPT Plus", when the provider names the plan.
    var name: String?
    /// "Connected 3 days ago".
    var connected: String
    /// "Resets at 3:45 PM", while the plan is used up.
    var resets: String?
}

/// The user's own key, as the page names it.
nonisolated struct KeyState: Sendable, Equatable {
    /// "sk-ant-api03…a1b2".
    var label: String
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
    /// Forget the user's key (asked first by the UI).
    var removeKey: @MainActor (ModelProvider) -> Void
    /// Forget the provider's plan: the ChatGPT sign-in or the Claude plan
    /// (asked first by the UI).
    var removePlan: @MainActor (ModelProvider) -> Void
    /// Sends the token `claude setup-token` printed, once, to keep. Answers
    /// an error to show, or nil when connected.
    var saveClaudePlan: @MainActor (_ token: String) async -> String?

    static let none = ModelAccountActions(
        load: {}, saveKey: { _, _ in nil }, signInWithChatGPT: {}, cancelChatGPT: {}, removeKey: { _ in },
        removePlan: { _ in }, saveClaudePlan: { _ in nil })
}
