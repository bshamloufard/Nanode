import Foundation

// The account: settings, limits, usage and the models it can use.

/// `GET /v1/me`.
public struct Me: Codable, Hashable, Sendable {
    public var userID: UUIDString
    public var settings: Settings
    public var limits: Limits

    public init(userID: UUIDString, settings: Settings, limits: Limits) {
        self.userID = userID
        self.settings = settings
        self.limits = limits
    }

    enum CodingKeys: String, CodingKey {
        case userID = "user_id"
        case settings, limits
    }
}

/// A user's settings, as `GET /v1/me` and `PATCH /v1/me/settings` return them.
public struct Settings: Codable, Hashable, Sendable {
    /// 60 to 86400; default 300.
    public var idleToWarmSecs: Int64
    /// 3600 to 2592000; default 259200.
    public var warmToColdSecs: Int64
    /// 1 to `limits.maxActiveThreads`; default 5.
    public var maxActiveThreads: Int
    /// 300 to 86400; default 7200.
    public var maxTurnSecs: Int64
    /// Micro-dollars; 0 means none.
    public var threadBudgetUSDMicros: Int64
    /// Micro-dollars; 0 means none.
    public var monthlyBudgetUSDMicros: Int64
    /// An `id` from `GET /v1/models`.
    public var defaultModel: String
    public var notify: Notify

    public init(
        idleToWarmSecs: Int64 = 300, warmToColdSecs: Int64 = 259_200, maxActiveThreads: Int = 5,
        maxTurnSecs: Int64 = 7200, threadBudgetUSDMicros: Int64 = 0, monthlyBudgetUSDMicros: Int64 = 0,
        defaultModel: String, notify: Notify = Notify()
    ) {
        self.idleToWarmSecs = idleToWarmSecs
        self.warmToColdSecs = warmToColdSecs
        self.maxActiveThreads = maxActiveThreads
        self.maxTurnSecs = maxTurnSecs
        self.threadBudgetUSDMicros = threadBudgetUSDMicros
        self.monthlyBudgetUSDMicros = monthlyBudgetUSDMicros
        self.defaultModel = defaultModel
        self.notify = notify
    }

    enum CodingKeys: String, CodingKey {
        case idleToWarmSecs = "idle_to_warm_secs"
        case warmToColdSecs = "warm_to_cold_secs"
        case maxActiveThreads = "max_active_threads"
        case maxTurnSecs = "max_turn_secs"
        case threadBudgetUSDMicros = "thread_budget_usd_micros"
        case monthlyBudgetUSDMicros = "monthly_budget_usd_micros"
        case defaultModel = "default_model"
        case notify
    }
}

/// Which pushes a user wants. All true by default.
public struct Notify: Codable, Hashable, Sendable {
    public var turnDone: Bool
    public var needsInput: Bool
    public var artifact: Bool

    public init(turnDone: Bool = true, needsInput: Bool = true, artifact: Bool = true) {
        self.turnDone = turnDone
        self.needsInput = needsInput
        self.artifact = artifact
    }

    enum CodingKeys: String, CodingKey {
        case turnDone = "turn_done"
        case needsInput = "needs_input"
        case artifact
    }
}

/// `PATCH /v1/me/settings`: any of the settings; `notify` may hold only some
/// of its flags.
public struct SettingsPatch: Codable, Hashable, Sendable {
    public var idleToWarmSecs: Int64?
    public var warmToColdSecs: Int64?
    public var maxActiveThreads: Int?
    public var maxTurnSecs: Int64?
    public var threadBudgetUSDMicros: Int64?
    public var monthlyBudgetUSDMicros: Int64?
    public var defaultModel: String?
    public var notify: NotifyPatch?

    public init(
        idleToWarmSecs: Int64? = nil, warmToColdSecs: Int64? = nil, maxActiveThreads: Int? = nil,
        maxTurnSecs: Int64? = nil, threadBudgetUSDMicros: Int64? = nil, monthlyBudgetUSDMicros: Int64? = nil,
        defaultModel: String? = nil, notify: NotifyPatch? = nil
    ) {
        self.idleToWarmSecs = idleToWarmSecs
        self.warmToColdSecs = warmToColdSecs
        self.maxActiveThreads = maxActiveThreads
        self.maxTurnSecs = maxTurnSecs
        self.threadBudgetUSDMicros = threadBudgetUSDMicros
        self.monthlyBudgetUSDMicros = monthlyBudgetUSDMicros
        self.defaultModel = defaultModel
        self.notify = notify
    }

    /// Check every range the contract gives, except `default_model`, which
    /// is checked against the model list (`unknown_model`).
    public func checkRanges(limits: Limits) -> ErrorCode? {
        func within<T: Comparable>(_ v: T?, _ lo: T, _ hi: T) -> Bool { v.map { $0 >= lo && $0 <= hi } ?? true }
        let ok =
            within(idleToWarmSecs, 60, 86_400) && within(warmToColdSecs, 3_600, 2_592_000)
            && within(maxActiveThreads, 1, limits.maxActiveThreads) && within(maxTurnSecs, 300, 86_400)
            && (threadBudgetUSDMicros.map { $0 >= 0 } ?? true) && (monthlyBudgetUSDMicros.map { $0 >= 0 } ?? true)
        return ok ? nil : .settingOutOfRange
    }

    /// Apply the patch to settings (for an optimistic update).
    public func apply(to settings: inout Settings) {
        if let v = idleToWarmSecs { settings.idleToWarmSecs = v }
        if let v = warmToColdSecs { settings.warmToColdSecs = v }
        if let v = maxActiveThreads { settings.maxActiveThreads = v }
        if let v = maxTurnSecs { settings.maxTurnSecs = v }
        if let v = threadBudgetUSDMicros { settings.threadBudgetUSDMicros = v }
        if let v = monthlyBudgetUSDMicros { settings.monthlyBudgetUSDMicros = v }
        if let v = defaultModel { settings.defaultModel = v }
        if let n = notify {
            if let v = n.turnDone { settings.notify.turnDone = v }
            if let v = n.needsInput { settings.notify.needsInput = v }
            if let v = n.artifact { settings.notify.artifact = v }
        }
    }

    enum CodingKeys: String, CodingKey {
        case idleToWarmSecs = "idle_to_warm_secs"
        case warmToColdSecs = "warm_to_cold_secs"
        case maxActiveThreads = "max_active_threads"
        case maxTurnSecs = "max_turn_secs"
        case threadBudgetUSDMicros = "thread_budget_usd_micros"
        case monthlyBudgetUSDMicros = "monthly_budget_usd_micros"
        case defaultModel = "default_model"
        case notify
    }
}

/// Part of `notify` in a settings patch.
public struct NotifyPatch: Codable, Hashable, Sendable {
    public var turnDone: Bool?
    public var needsInput: Bool?
    public var artifact: Bool?

    public init(turnDone: Bool? = nil, needsInput: Bool? = nil, artifact: Bool? = nil) {
        self.turnDone = turnDone
        self.needsInput = needsInput
        self.artifact = artifact
    }

    enum CodingKeys: String, CodingKey {
        case turnDone = "turn_done"
        case needsInput = "needs_input"
        case artifact
    }
}

/// The server's caps (`limits` in `GET /v1/me`). Caps added later are ignored.
public struct Limits: Codable, Hashable, Sendable {
    /// The largest `max_active_threads` a user may set.
    public var maxActiveThreads: Int
    /// Whether `DELETE /v1/me` also deletes the sign-in user. Absent from an
    /// older server: false.
    public var deletesSignIn: Bool

    public init(maxActiveThreads: Int, deletesSignIn: Bool = false) {
        self.maxActiveThreads = maxActiveThreads
        self.deletesSignIn = deletesSignIn
    }

    enum CodingKeys: String, CodingKey {
        case maxActiveThreads = "max_active_threads"
        case deletesSignIn = "deletes_sign_in"
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        maxActiveThreads = try c.decode(Int.self, forKey: .maxActiveThreads)
        deletesSignIn = try c.decodeIfPresent(Bool.self, forKey: .deletesSignIn) ?? false
    }
}

/// Query of `GET /v1/usage`.
public struct UsageQuery: Codable, Hashable, Sendable {
    /// Start of the period, inclusive.
    public var from: Timestamp?
    /// End of the period, exclusive.
    public var to: Timestamp?

    public init(from: Timestamp? = nil, to: Timestamp? = nil) {
        self.from = from
        self.to = to
    }

    public var queryItems: [URLQueryItem] {
        var items: [URLQueryItem] = []
        if let from { items.append(URLQueryItem(name: "from", value: from.rfc3339)) }
        if let to { items.append(URLQueryItem(name: "to", value: to.rfc3339)) }
        return items
    }
}

/// `GET /v1/usage`.
public struct UsageReport: Codable, Hashable, Sendable {
    /// Includes what deleted threads spent.
    public var total: Usage
    public var threads: [ThreadUsage]

    public init(total: Usage, threads: [ThreadUsage]) {
        self.total = total
        self.threads = threads
    }
}

/// One thread's line in a usage report.
public struct ThreadUsage: Codable, Hashable, Sendable {
    public var threadID: UUIDString
    public var title: String
    public var usage: Usage

    public init(threadID: UUIDString, title: String, usage: Usage) {
        self.threadID = threadID
        self.title = title
        self.usage = usage
    }

    enum CodingKeys: String, CodingKey {
        case threadID = "thread_id"
        case title, usage
    }
}

/// `GET /v1/models`.
public struct ModelList: Codable, Hashable, Sendable {
    public var models: [ModelInfo]

    public init(models: [ModelInfo]) { self.models = models }
}

/// A model a thread may use.
public struct ModelInfo: Codable, Hashable, Sendable, Identifiable {
    /// What `model` fields hold.
    public var id: String
    /// For people: "Opus 5.5".
    public var name: String
    /// A line on what it is for.
    public var description: String?
    /// The efforts it takes, least first; empty when it takes none.
    public var efforts: [String]
    /// What it runs at when a thread names no effort.
    public var defaultEffort: String?
    /// In the picker's first list; the rest are "More models".
    public var featured: Bool
    /// Who runs it. A server older than model accounts names none: Anthropic.
    public var provider: ModelProvider
    /// Whether this user can run it now: a plan or key of theirs for its
    /// provider is connected.
    /// A server older than model accounts says nothing: every model it
    /// lists runs.
    public var available: Bool

    public init(
        id: String, name: String, description: String? = nil, efforts: [String] = [], defaultEffort: String? = nil,
        featured: Bool = false, provider: ModelProvider = .anthropic, available: Bool = true
    ) {
        self.id = id
        self.name = name
        self.description = description
        self.efforts = efforts
        self.defaultEffort = defaultEffort
        self.featured = featured
        self.provider = provider
        self.available = available
    }

    enum CodingKeys: String, CodingKey {
        case id, name, description, efforts, featured, provider, available
        case defaultEffort = "default_effort"
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        name = try c.decode(String.self, forKey: .name)
        description = try c.decodeIfPresent(String.self, forKey: .description)
        efforts = try c.decodeIfPresent([String].self, forKey: .efforts) ?? []
        defaultEffort = try c.decodeIfPresent(String.self, forKey: .defaultEffort)
        featured = try c.decodeIfPresent(Bool.self, forKey: .featured) ?? false
        provider = try c.decodeIfPresent(ModelProvider.self, forKey: .provider) ?? .anthropic
        available = try c.decodeIfPresent(Bool.self, forKey: .available) ?? true
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(id, forKey: .id)
        try c.encode(name, forKey: .name)
        try c.encodeIfPresent(description, forKey: .description)
        if !efforts.isEmpty { try c.encode(efforts, forKey: .efforts) }
        try c.encodeIfPresent(defaultEffort, forKey: .defaultEffort)
        try c.encode(featured, forKey: .featured)
        try c.encode(provider, forKey: .provider)
        try c.encode(available, forKey: .available)
    }
}
