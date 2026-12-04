import Foundation

// View state is plain values: the UI renders them and calls closures back.
// Nothing here knows about the network, the cache or the protocol. All types
// are `nonisolated` and `Sendable` so a model can build them anywhere.

/// Whose turn it is. Every colour in the app comes from this.
nonisolated enum Tone: Sendable, Hashable {
    /// Blue: the agent is working or driving the machine.
    case agent
    /// Amber: the user's turn (a decision, or the user driving).
    case user
    /// Green: done.
    case done
    /// Red: failed or destructive.
    case failed
    /// Neutral: asleep, nothing happening.
    case idle
}

/// The app's connection to the control plane.
nonisolated enum ConnectionState: Sendable, Hashable {
    case live
    case connecting
    case offline
}

/// A short message shown at the top of the screen. A new `id` shows it
/// again even when the text repeats; the UI hides it by itself.
nonisolated struct ToastState: Sendable, Hashable, Identifiable {
    var id: UUID = UUID()
    var text: String
}
