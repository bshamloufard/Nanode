/// Whose turn it is. Every hue in the app comes from this, and only as a
/// mark (a dot, a glyph, a sign); everything else is grey.
nonisolated enum Tone: Sendable, Hashable {
    /// Blue: the agent is working or driving the machine.
    case agent
    /// Amber: the user's (a decision, the user driving, or a warning to read).
    case user
    /// Green: done, connected, added.
    case done
    /// Red: failed, offline, removed, destructive.
    case failed
    /// Neutral: asleep, nothing happening.
    case idle
}
