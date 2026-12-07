import SwiftUI

/// The pill above the composer: what the thread is doing, and the one action
/// that fits (Stop while working, Review when it needs you).
///
/// The dot carries the turn's colour and nothing else does: the bar stays
/// clear glass, the words stay grey, and the action is a secondary button,
/// so the pill never competes with the decision it points at.
struct StatusPill: View {
    let status: StatusPillState
    let action: (StatusAction) -> Void

    var body: some View {
        HStack(spacing: Spacing.m) {
            dot
            label
                .type(.callout)
                .foregroundStyle(status.tone == .idle ? Palette.textSecondary : Palette.text)
                .lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
            if let a = status.action {
                button(for: a)
            }
        }
        .padding(.leading, Spacing.xl)
        .padding(.trailing, status.action == nil ? Spacing.xl : Spacing.s)
        .floatingBar()
        .animation(Motion.tone, value: status.tone)
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder
    private var dot: some View {
        if status.tone == .user && status.action == .review {
            RingingDot()
        } else {
            StatusDot(color: status.tone.color, pulsing: status.pulsing)
        }
    }

    @ViewBuilder
    private var label: some View {
        if let since = status.since {
            TimelineView(.periodic(from: since, by: 1)) { context in
                Text("\(status.text) · \(Self.clock(context.date.timeIntervalSince(since)))")
                    .monospacedDigit()
            }
        } else {
            Text(status.text)
        }
    }

    @ViewBuilder
    private func button(for a: StatusAction) -> some View {
        switch a {
        case .stop:
            Button("Stop") { action(.stop) }
                .buttonStyle(.action(.secondary, size: .small))
                .accessibilityHint("Stops the agent's turn")
        case .review:
            Button("Review") { action(.review) }
                .buttonStyle(.action(.secondary, size: .small))
                .accessibilityHint("Opens the decision")
        }
    }

    static func clock(_ seconds: TimeInterval) -> String {
        let s = max(0, Int(seconds))
        if s >= 3600 { return String(format: "%d:%02d:%02d", s / 3600, (s / 60) % 60, s % 60) }
        return String(format: "%d:%02d", s / 60, s % 60)
    }
}
