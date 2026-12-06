import Foundation
import NanodeProto

/// A repository the user can start a thread in.
nonisolated struct RepoChoice: Identifiable, Hashable, Sendable {
    var owner: String
    var name: String
    var defaultBranch: String

    var id: String { "\(owner)/\(name)" }
    var fullName: String { "\(owner)/\(name)" }
}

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

    init(id: String, name: String, description: String? = nil, efforts: [String] = [],
         defaultEffort: String? = nil, featured: Bool = true) {
        self.id = id
        self.name = name
        self.description = description
        self.efforts = efforts
        self.defaultEffort = defaultEffort
        self.featured = featured
    }

    init(_ info: ModelInfo) {
        self.init(id: info.id, name: info.name, description: info.description, efforts: info.efforts,
                  defaultEffort: info.defaultEffort, featured: info.featured)
    }

    /// The effort a thread runs at when `chosen` is what was picked: the
    /// pick if the model takes it, else the model's default.
    func effort(_ chosen: String?) -> String? {
        if let chosen, efforts.contains(chosen) { return chosen }
        return defaultEffort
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

/// The new-thread screen.
nonisolated struct NewThreadState: Sendable, Equatable {
    var repos: [RepoChoice]
    var models: [ModelChoice]
    var defaultModelID: String?
    /// Up to three recent threads to reopen; the section hides when empty.
    var recent: [ThreadRowState]
    var connection: ConnectionState
    /// Whether a GitHub account is linked (no repositories can be listed without one).
    var githubLinked: Bool
    var isLoadingRepos: Bool
}
