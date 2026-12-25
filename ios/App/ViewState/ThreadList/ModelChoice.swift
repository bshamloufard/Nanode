import Foundation
import NanodeProto

/// A model the agent can run with.
nonisolated struct ModelChoice: Identifiable, Hashable, Sendable {
    var id: String
    /// For people: "Opus 5.5".
    var name: String
    /// A line on what it is for.
    var description: String? = nil
    /// The efforts it takes, least first; empty when it takes none.
    var efforts: [String] = []
    /// What it runs at when the thread names no effort.
    var defaultEffort: String? = nil
    /// In the picker's first list; the rest are under "More models".
    var featured: Bool = true
    /// Who runs it.
    var provider: ModelProvider = .anthropic
    /// The user can run it now (Settings, Models: a plan or key for its
    /// provider). Pickers offer only these.
    var available: Bool = true

    init(
        id: String, name: String, description: String? = nil, efforts: [String] = [],
        defaultEffort: String? = nil, featured: Bool = true, provider: ModelProvider = .anthropic,
        available: Bool = true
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

    init(_ info: ModelInfo) {
        self.init(
            id: info.id, name: info.name, description: info.description, efforts: info.efforts,
            defaultEffort: info.defaultEffort, featured: info.featured, provider: info.provider,
            available: info.available)
    }

    /// The model a new thread starts on: the pick, else the user's default,
    /// else the first listed, whichever the user can run first. This is the
    /// server's own order for a thread made with none (client-protocol.md).
    /// When the user can run none, the one it would have been: the server
    /// then says which account is missing.
    static func forNewThread(picked: String?, preferred: String?, in models: [ModelChoice]) -> ModelChoice? {
        let wanted = [picked, preferred].compactMap { id in models.first { $0.id == id } } + models
        return wanted.first(where: \.available) ?? wanted.first
    }

    /// The effort a thread runs at when `chosen` is what was picked: the
    /// pick if the model takes it, else the model's default.
    func effort(_ chosen: String?) -> String? {
        if let chosen, efforts.contains(chosen) { return chosen }
        return defaultEffort
    }

    /// The effort a request names for `chosen`: the pick if the model
    /// takes it, else none, so the model's default applies.
    func requestEffort(_ chosen: String?) -> String? {
        chosen.flatMap { efforts.contains($0) ? $0 : nil }
    }

    /// "Opus 5.5 · High": the name, and the effort it runs at when it takes one.
    func summary(effort chosen: String?) -> String {
        guard let level = effort(chosen) else { return name }
        return "\(name) · \(EffortLabel.name(level))"
    }
}

/// How an effort reads.
nonisolated enum EffortLabel {
    static func name(_ effort: String) -> String {
        switch effort {
        case "low": "Low"
        case "medium": "Medium"
        case "high": "High"
        case "xhigh": "Extra high"
        case "max": "Max"
        default: effort.prefix(1).uppercased() + effort.dropFirst()
        }
    }

    static func detail(_ effort: String) -> String? {
        switch effort {
        case "low": "Quickest, for simple, well-scoped tasks"
        case "medium": "Balanced speed and depth"
        case "high": "Thinks harder before it acts"
        case "xhigh": "For long, demanding work"
        case "max": "Everything it has, whatever it takes"
        default: nil
        }
    }
}
