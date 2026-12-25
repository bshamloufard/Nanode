import Testing

/// Wait (polling) until `condition` holds.
@MainActor
func eventually(_ what: String, _ condition: () -> Bool) async throws {
    let start = ContinuousClock.now
    while !condition() {
        try #require(ContinuousClock.now - start < .seconds(20), "timed out waiting: \(what)")
        try await Task.sleep(for: .milliseconds(3))
    }
}
