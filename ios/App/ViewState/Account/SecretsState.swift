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

struct SecretsActions {
    var load: @MainActor () -> Void
    /// Sends the value once. Answers an error to show, or nil when saved.
    var save: @MainActor (_ name: String, _ value: String) async -> String?
    /// Asked first by the UI.
    var delete: @MainActor (_ name: String) -> Void

    static let none = SecretsActions(load: {}, save: { _, _ in nil }, delete: { _ in })
}
