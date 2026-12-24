import SwiftUI

/// What it has cost, what its state means, and pausing it now.
struct PowerPage: View {
    let power: MachinePowerState
    let pause: () async -> Bool
    let stopTurn: () -> Void
    let motion: MachineMotion

    /// The pause request is in flight, or was taken and its state is on its way.
    @State private var pausing = false

    var body: some View {
        RowScroll(row: .power, motion: motion) {
            if let cost = power.cost {
                Text(cost).type(.sum).monospacedDigit().accessibilityLabel("Cost so far, \(cost)")
            }
            Text(power.explanation)
                .type(.rowTitle, weight: .regular, leading: .prose)
                .foregroundStyle(Palette.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.vertical, Spacing.s)
            if power.counts {
                TimelineView(.periodic(from: .now, by: 1)) { context in facts(now: context.date) }
            } else {
                facts(now: .now)
            }
            act
        }
        .onChange(of: power.phase) { _, _ in pausing = false }
    }

    private func facts(now: Date) -> some View {
        VStack(spacing: 0) {
            if let pauses = power.pausesValue(now: now) { PlainRow(name: "Pauses", value: pauses) }
            if let shutsDown = power.shutsDownValue(now: now) { PlainRow(name: "Shuts down", value: shutsDown) }
            if let repo = power.repo { PlainRow(name: "Repository", value: repo) }
        }
    }

    @ViewBuilder private var act: some View {
        if power.canPause {
            Button {
                pausing = true
                Task { if await !pause() { pausing = false } }
            } label: { BusyLabel("Pause now", busy: pausing).type(.button).frame(minHeight: Layout.tapTarget) }
                .buttonStyle(.press())
                .disabled(pausing)
                .accessibilityHint("Stops the machine and keeps its disk")
        } else if power.turnOpen {
            Button("Stop the turn", action: stopTurn)
                .type(.button)
                .frame(minHeight: Layout.tapTarget)
                .buttonStyle(.press())
        }
    }
}
