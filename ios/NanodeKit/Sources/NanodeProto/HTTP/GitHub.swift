import Foundation

/// `GET /v1/github/repos`.
public struct GitHubRepos: Codable, Hashable, Sendable {
    /// Absent when nothing is linked.
    public var githubLogin: String?
    public var installations: [GitHubInstallation]

    public init(githubLogin: String? = nil, installations: [GitHubInstallation]) {
        self.githubLogin = githubLogin
        self.installations = installations
    }

    enum CodingKeys: String, CodingKey {
        case githubLogin = "github_login"
        case installations
    }
}

/// One installation of the GitHub App.
public struct GitHubInstallation: Codable, Hashable, Sendable {
    /// GitHub's integer id.
    public var installationID: Int64
    /// The account it is installed on (its login).
    public var account: String
    public var repos: [GitHubRepo]

    public init(installationID: Int64, account: String, repos: [GitHubRepo]) {
        self.installationID = installationID
        self.account = account
        self.repos = repos
    }

    enum CodingKeys: String, CodingKey {
        case installationID = "installation_id"
        case account, repos
    }
}

/// A repository an installation reaches.
public struct GitHubRepo: Codable, Hashable, Sendable {
    public var owner: String
    public var name: String
    public var defaultBranch: String

    public init(owner: String, name: String, defaultBranch: String) {
        self.owner = owner
        self.name = name
        self.defaultBranch = defaultBranch
    }

    enum CodingKeys: String, CodingKey {
        case owner, name
        case defaultBranch = "default_branch"
    }
}

/// `GET /v1/github/install-url`. Both URLs carry the linking `state`: they
/// are credentials for ten minutes.
public struct InstallURL: Codable, Hashable, Sendable {
    public var url: Secret
    public var authorizeURL: Secret
    public var expiresAt: Timestamp

    public init(url: Secret, authorizeURL: Secret, expiresAt: Timestamp) {
        self.url = url
        self.authorizeURL = authorizeURL
        self.expiresAt = expiresAt
    }

    enum CodingKeys: String, CodingKey {
        case url
        case authorizeURL = "authorize_url"
        case expiresAt = "expires_at"
    }
}

/// `POST /v1/github/link`.
public struct GitHubLinkRequest: Codable, Hashable, Sendable {
    /// The link code the linking page showed. Works once.
    public var code: Secret

    public init(code: Secret) { self.code = code }
}
