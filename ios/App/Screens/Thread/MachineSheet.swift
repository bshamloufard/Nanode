import SwiftUI

/// The machine sheet's content: whether the thread's machine is on, what
/// that costs, and pausing it now. Opened from the header's status line;
/// presented with `bottomSheet`, which brings the chrome. It reads the
/// thread's state, so it follows Pausing and Paused as they arrive.
struct MachineSheet: View {
    let power: MachinePowerState
    let pause: () async -> Bool
    let stopTurn: () -> Void
    let dismiss: () -> Void

    /// The pause request is in flight, or was taken and its state is on its way.
    @State private var pausing = false

    var body: some View {
        SheetHeading(status: StatusLabel(power.word, color: labelColor)) {
            VStack(alignment: .leading, spacing: Spacing.s) {
                Text(power.title)
                    .type(.sheetTitle)
                    .foregroundStyle(Palette.text)
                Text(power.explanation)
                    .type(.callout, weight: .regular)
                    .foregroundStyle(Palette.textSecondary)
            }
            .fixedSize(horizontal: false, vertical: true)
        }

        if power.counts {
            TimelineView(.periodic(from: .now, by: 1)) { context in rows(now: context.date) }
        } else {
            rows(now: .now)
        }

        actions
            .onChange(of: power.phase) { _, _ in pausing = false }
    }

    private var labelColor: Color {
        power.tone == .idle ? Palette.textSecondary : power.tone.color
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
            VStack(spacing: 0) {
                ForEach(items, id: \.label) { item in
                    if item.label != items.first?.label { RowDivider() }
                    SettingsValueRow(label: item.label, value: item.value, mono: item.mono)
                }
            }
            .panel(padding: 0)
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
            VStack(alignment: .leading, spacing: Spacing.s) {
                Text("To pause it sooner, stop the turn first.")
                    .type(.caption)
                    .foregroundStyle(Palette.textTertiary)
                    .padding(.horizontal, Spacing.xs)
                Button("Stop the turn", action: stopTurn)
                    .buttonStyle(.action(.secondary, size: .large))
            }
        } else {
            Button("Close", action: dismiss)
                .buttonStyle(.action(.secondary, fullWidth: true))
        }
    }
}
