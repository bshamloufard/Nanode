import SwiftUI

/// The machine sheet's content: whether the thread's machine is on, what
/// that costs, and pausing it now. Opened from the header's status line and
/// the machine menu; presented with `bottomSheet`, which brings the chrome.
/// It reads the thread's state, so it follows Pausing and Paused as they
/// arrive.
struct MachineSheet: View {
    let power: MachinePowerState
    let pause: () async -> Bool
    let stopTurn: () -> Void

    /// The pause request is in flight, or was taken and its state is on its way.
    @State private var pausing = false

    var body: some View {
        SheetHeading(mark: power.mark, title: power.title, detail: power.explanation)
            .onChange(of: power.phase) { _, _ in pausing = false }

        if power.counts {
            TimelineView(.periodic(from: .now, by: 1)) { context in rows(now: context.date) }
        } else {
            rows(now: .now)
        }

        actions
    }

    @ViewBuilder
    private func rows(now: Date) -> some View {
        let items: [(label: String, value: String, mono: Bool)] = [
            power.pausesValue(now: now).map { ("Pauses", $0, false) },
            power.shutsDownValue(now: now).map { ("Shuts down", $0, false) },
            power.cost.map { ("Cost so far", $0, true) },
            power.repo.map { ("Repository", $0, true) },
        ].compactMap { $0 }
        if !items.isEmpty {
            FactRows(facts: items)
        }
    }

    @ViewBuilder
    private var actions: some View {
        if power.canPause {
            Button {
                pausing = true
                Task { if await !pause() { pausing = false } }
            } label: {
                BusyLabel("Pause now", busy: pausing)
            }
            .buttonStyle(.action(.primary, size: .large))
            .disabled(pausing)
            .accessibilityHint("Stops the machine and keeps its disk")
        } else if power.turnOpen {
            Button("Stop the turn", action: stopTurn)
                .buttonStyle(.action(.secondary, size: .large))
                .accessibilityHint("The machine can pause once the turn is over")
        }
    }
}
