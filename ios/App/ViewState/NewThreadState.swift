import Foundation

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
    var name: String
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
