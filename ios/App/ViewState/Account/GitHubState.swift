import Foundation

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
