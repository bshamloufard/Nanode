// The accounts with model providers: keys and plans.

/// A model provider (client-protocol.md, Model accounts).
public struct ModelProvider: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let anthropic: Self = "anthropic"
    public static let openai: Self = "openai"

    public static let known: [Self] = [.anthropic, .openai]
}

/// A way to connect a provider (decision 0033): a subscription plan, used
/// first, or the user's own API key, used when the plan is used up.
public struct ModelAccountKind: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let apiKey: Self = "api_key"
    /// A ChatGPT plan, through Sign in with ChatGPT (OpenAI only).
    public static let chatgpt: Self = "chatgpt"
    /// A Claude plan, run by the real Claude Code with a token the user made
    /// with `claude setup-token` (Anthropic only; decision 0032).
    public static let claudePlan: Self = "claude_plan"

    public static let known: [Self] = [.apiKey, .chatgpt, .claudePlan]
}

/// Whether a key is still accepted.
public struct ModelAccountStatus: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let ok: Self = "ok"
    /// A key revoked, a sign-in ended: the user connects again.
    public static let needsSignIn: Self = "needs_sign_in"

    public static let known: [Self] = [.ok, .needsSignIn]
}

/// Whether a plan can run threads now.
public struct PlanStatus: OpenEnum {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }

    public static let ok: Self = "ok"
    /// The provider stopped accepting it: the user connects again.
    public static let needsSignIn: Self = "needs_sign_in"
    /// Used up until ``Plan/resetsAt``; the user's API key, if any, runs meanwhile.
    public static let limited: Self = "limited"

    public static let known: [Self] = [.ok, .needsSignIn, .limited]
}

/// The user's subscription with a provider: a Claude plan or a ChatGPT
/// sign-in. Its credential is never sent.
public struct Plan: Codable, Hashable, Sendable {
    /// ``ModelAccountKind/claudePlan`` or ``ModelAccountKind/chatgpt``.
    public var kind: ModelAccountKind
    /// What a person recognises it by: a ChatGPT email, a Claude token's ends.
    public var label: String?
    /// The plan's name as the provider writes it ("plus"), when it says.
    public var name: String?
    public var connectedAt: Timestamp
    public var status: PlanStatus
    public var resetsAt: Timestamp?

    public init(
        kind: ModelAccountKind, label: String? = nil, name: String? = nil, connectedAt: Timestamp,
        status: PlanStatus = .ok, resetsAt: Timestamp? = nil
    ) {
        self.kind = kind
        self.label = label
        self.name = name
        self.connectedAt = connectedAt
        self.status = status
        self.resetsAt = resetsAt
    }

    enum CodingKeys: String, CodingKey {
        case kind, label, name, status
        case connectedAt = "connected_at"
        case resetsAt = "resets_at"
    }
}

/// The user's own API key with a provider. The key itself is never sent.
public struct APIKey: Codable, Hashable, Sendable {
    /// Its ends: "sk-ant-api03…a1b2".
    public var label: String
    public var connectedAt: Timestamp
    public var status: ModelAccountStatus

    public init(label: String, connectedAt: Timestamp, status: ModelAccountStatus = .ok) {
        self.label = label
        self.connectedAt = connectedAt
        self.status = status
    }

    enum CodingKeys: String, CodingKey {
        case label, status
        case connectedAt = "connected_at"
    }
}

/// One provider as the user has connected it. Nanode holds no model keys
/// of its own (decision 0033): with neither a plan nor a key, the
/// provider's models do not run.
public struct ProviderAccount: Codable, Hashable, Sendable {
    public var provider: ModelProvider
    /// For people: "OpenAI".
    public var name: String
    /// The ways this server lets the user connect, in the order a page offers them.
    public var methods: [ModelAccountKind]
    /// The user's plan, used first; absent when they have none.
    public var plan: Plan?
    /// The user's own key, used when the plan is used up or absent.
    public var key: APIKey?

    public init(
        provider: ModelProvider, name: String, methods: [ModelAccountKind], plan: Plan? = nil,
        key: APIKey? = nil
    ) {
        self.provider = provider
        self.name = name
        self.methods = methods
        self.plan = plan
        self.key = key
    }
}

/// `GET /v1/model-accounts`.
public struct ProviderAccountList: Codable, Hashable, Sendable {
    public var providers: [ProviderAccount]

    public init(providers: [ProviderAccount]) { self.providers = providers }
}

/// `PUT /v1/model-accounts/{provider}/api-key`.
public struct PutAPIKeyRequest: Codable, Hashable, Sendable {
    public var key: Secret

    public init(key: Secret) { self.key = key }
}

/// `PUT /v1/model-accounts/anthropic/claude-plan`: what `claude setup-token` printed.
public struct PutClaudePlanRequest: Codable, Hashable, Sendable {
    public var token: Secret

    public init(token: Secret) { self.token = token }
}

/// `POST /v1/model-accounts/openai/chatgpt`.
public struct ChatGPTSignInRequest: Codable, Hashable, Sendable {
    /// `http://127.0.0.1:<port>/auth/callback`: where the client listens.
    public var redirectURI: String

    public init(redirectURI: String) { self.redirectURI = redirectURI }

    enum CodingKeys: String, CodingKey {
        case redirectURI = "redirect_uri"
    }
}

/// The answer to ``ChatGPTSignInRequest``: where the user signs in.
public struct ChatGPTSignInStart: Codable, Hashable, Sendable {
    /// Carries the sign-in's `state`: a credential for ten minutes.
    public var authorizeURL: Secret
    public var expiresAt: Timestamp

    public init(authorizeURL: Secret, expiresAt: Timestamp) {
        self.authorizeURL = authorizeURL
        self.expiresAt = expiresAt
    }

    enum CodingKeys: String, CodingKey {
        case authorizeURL = "authorize_url"
        case expiresAt = "expires_at"
    }
}

/// `POST /v1/model-accounts/openai/chatgpt/finish`: the query OpenAI sent
/// to the client's loopback address.
public struct ChatGPTSignInFinish: Codable, Hashable, Sendable {
    public var state: Secret
    public var code: Secret
    /// The client id OpenAI issued, when the callback carries one: a first
    /// sign-in always does, a later one (reusing the id) may not.
    public var clientID: String?

    public init(state: Secret, code: Secret, clientID: String?) {
        self.state = state
        self.code = code
        self.clientID = clientID
    }

    enum CodingKeys: String, CodingKey {
        case state, code
        case clientID = "client_id"
    }
}
