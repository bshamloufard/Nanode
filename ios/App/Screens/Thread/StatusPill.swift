import SwiftUI

/// The pill above the composer: what the thread is doing, in its colour, and
/// the one action that fits (Stop while working, Review when it needs you).
struct StatusPill: View {
    let status: StatusPillState
    let action: (StatusAction) -> Void

    var body: some View {
        HStack(spacing: 10) {
            dot
            label
                .type(.callout)
                .foregroundStyle(status.tone == .idle ? Palette.text(0.6) : Palette.text)
                .lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
            if let a = status.action {
                button(for: a)
            }
        }
        .padding(.leading, 18)
        .padding(.trailing, status.action == nil ? 18 : 6)
        .frame(height: 50)
        .navGlass(in: .capsule)
        .overlay { Capsule().strokeBorder(ringColor, lineWidth: 1) }
        .shadow(color: .black.opacity(0.35), radius: 12, y: 8)
        .animation(.easeInOut(duration: 0.6), value: status.tone)
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder
    private var dot: some View {
        if status.tone == .user && status.action == .review {
            RingingDot(color: Palette.amber, size: 8)
        } else {
            StatusDot(color: status.tone.color, size: 8, pulsing: status.pulsing, period: 1.2)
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

    private var ringColor: Color {
        switch status.tone {
        case .user: Palette.amber.opacity(0.45)
        case .done: Palette.green.opacity(0.3)
        case .failed: Palette.red.opacity(0.35)
        case .agent, .idle: .clear
        }
    }

    @ViewBuilder
    private func button(for a: StatusAction) -> some View {
        switch a {
        case .stop:
            Button("Stop") { action(.stop) }
                .buttonStyle(PillButtonStyle(kind: .quiet))
                .accessibilityHint("Stops the agent's turn")
        case .review:
            Button("Review") { action(.review) }
                .buttonStyle(PillButtonStyle(kind: .amberRing))
                .accessibilityHint("Opens the decision")
        }
    }

    static func clock(_ seconds: TimeInterval) -> String {
        let s = max(0, Int(seconds))
        if s >= 3600 { return String(format: "%d:%02d:%02d", s / 3600, (s / 60) % 60, s % 60) }
        return String(format: "%d:%02d", s / 60, s % 60)
    }
}

private struct PillButtonStyle: ButtonStyle {
    enum Kind { case quiet, amberRing }
    let kind: Kind

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .type(.callout, weight: .semibold)
            .foregroundStyle(kind == .amberRing ? Palette.amber : Palette.text)
            .padding(.horizontal, 16)
            .frame(height: 38)
            .background(background(pressed: configuration.isPressed), in: .capsule)
            .overlay {
                if kind == .amberRing {
                    Capsule().strokeBorder(Palette.amber.opacity(0.6), lineWidth: 1)
                }
            }
            .frame(minHeight: 44)
            .contentShape(.capsule)
            .modifier(PressEffect(isPressed: configuration.isPressed, scale: 0.92))
    }

    private func background(pressed: Bool) -> Color {
        switch kind {
        case .quiet: Color.white.opacity(pressed ? 0.16 : 0.1)
        case .amberRing: Palette.amber.opacity(pressed ? 0.2 : 0.1)
        }
    }
}
