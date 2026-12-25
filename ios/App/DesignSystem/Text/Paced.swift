import SwiftUI

/// Shows a value that can change faster than it can be read (what a busy
/// agent is doing, the last line of a build), each one long enough to be
/// taken in. Only the latest is ever shown next: what came and went in
/// between is left out, never queued.
struct Paced<Value: Equatable, Content: View>: View {
    let value: Value
    let pace: (_ shown: Value, _ next: Value) -> Pace
    @ViewBuilder let content: (Value) -> Content

    @State private var shown: (value: Value, since: ContinuousClock.Instant)?

    var body: some View {
        content(shown?.value ?? value)
            .task(id: value) {
                if let shown {
                    guard shown.value != value else { return }
                    let pace = pace(shown.value, value)
                    let wait = max(pace.stay - (ContinuousClock.now - shown.since), pace.settle)
                    if wait > .zero { try? await Task.sleep(for: wait) }
                    if Task.isCancelled { return }
                }
                shown = (value, .now)
            }
    }
}

/// When the next value may take the place of the one that is shown.
struct Pace {
    /// How long the shown one has been up, at least.
    var stay: Duration = .zero
    /// How long the next one has held, at least: what is over sooner than
    /// this is never shown.
    var settle: Duration = .zero

    static let atOnce = Pace()
}
