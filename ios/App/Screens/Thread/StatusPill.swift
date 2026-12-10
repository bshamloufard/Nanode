import SwiftUI

/// The pill above the composer: what the thread is doing, and the one action
/// that fits (Stop while working, Review when it needs you).
///
/// The mark carries the turn's colour and nothing else does: the bar stays
/// clear glass, the words stay grey, and the action is a secondary button,
/// so the pill never competes with the decision it points at.
///
/// A turn that waits for a background task says so: the mark circles
/// instead of pulsing, the words name the task, and a second line shows
/// the last thing the task printed, so waiting never looks like stuck.
struct StatusPill: View {
    let status: StatusPillState
    let action: (StatusAction) -> Void
    /// A tap on the words, when they name a task: its output.
    var openTask: (String) -> Void = { _ in }

    var body: some View {
        HStack(spacing: Spacing.m) {
            mark
            if let taskID = status.taskID {
                Button { openTask(taskID) } label: { words }
                    .buttonStyle(.press(.row))
                    .accessibilityHint("Shows the task's output")
            } else {
                words
            }
            if let a = status.action {
                button(for: a)
            }
        }
        .padding(.leading, Spacing.xl)
        .padding(.trailing, status.action == nil ? Spacing.xl : Spacing.s)
        .floatingBar()
        .animation(Motion.tone, value: status.tone)
        .animation(Motion.tone, value: status.mark)
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder
    private var mark: some View {
        ZStack {
            if status.tone == .user && status.action == .review {
                RingingDot()
            } else if status.mark == .orbit {
                OrbitMark(tone: status.tone).transition(.opacity)
            } else {
                StatusDot(color: status.tone.color, pulsing: status.pulsing).transition(.opacity)
            }
        }
        // One width for every mark, so the words do not shift when the
        // pulse gives way to the orbit.
        .frame(width: OrbitMark.size)
    }

    private var words: some View {
        VStack(alignment: .leading, spacing: Spacing.xxs) {
            Group {
                if status.line == nil {
                    label
                } else {
                    // With a second line the clock moves down to it, and
                    // the words (which name a task) get the whole width.
                    Text(status.text)
                        .lineLimit(1)
                        .minimumScaleFactor(0.9)
                }
            }
            .type(.callout)
            .foregroundStyle(status.tone == .idle ? Palette.textSecondary : Palette.text)
            if let line = status.line {
                HStack(alignment: .firstTextBaseline, spacing: Spacing.s - Spacing.xxs) {
                    if let since = status.since {
                        clock(since)
                            .type(.caption, weight: .medium)
                            .foregroundStyle(Palette.textSecondary)
                    }
                    RollingLine(key: line.text) {
                        Text(line.text)
                            .type(line.isOutput ? .monoSmall : .caption)
                            .foregroundStyle(Palette.textTertiary)
                            .lineLimit(1)
                            .truncationMode(.tail)
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .frame(minHeight: Layout.tapTarget)
        .contentShape(.rect)
        .accessibilityElement(children: .combine)
    }

    /// The words, then the clock. The clock never gives way: long words
    /// are cut short before the time is.
    @ViewBuilder
    private var label: some View {
        if let since = status.since {
            HStack(spacing: 0) {
                Text(status.text)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Text(" · ")
                clock(since)
            }
        } else {
            Text(status.text).lineLimit(1)
        }
    }

    private func clock(_ since: Date) -> some View {
        TimelineView(.periodic(from: since, by: 1)) { context in
            Text(Self.clock(context.date.timeIntervalSince(since)))
                .monospacedDigit()
                .lineLimit(1)
        }
        .fixedSize()
        .layoutPriority(1)
    }

    @ViewBuilder
    private func button(for a: StatusAction) -> some View {
        switch a {
        case .stop:
            Button("Stop") { action(.stop) }
                .buttonStyle(.action(.secondary, size: .small))
                .accessibilityHint("Stops the agent's turn")
        case .stopWaiting:
            Button("Stop waiting") { action(.stopWaiting) }
                .buttonStyle(.action(.secondary, size: .small))
                .accessibilityHint("Ends the agent's turn. The task keeps running.")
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

private extension StatusLine {
    var text: String {
        switch self {
        case .output(let text), .note(let text): text
        }
    }

    var isOutput: Bool {
        if case .output = self { return true }
        return false
    }
}
