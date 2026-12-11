import SwiftUI

/// What the thread is doing this moment, as the timeline's last row, so it
/// moves down as the work grows: the status mark, the words shimmering,
/// and how long the turn has run. While the turn waits for a task, the
/// last thing the task said rolls in under the words, so waiting never
/// looks like stuck, and a tap opens the task's output.
struct ActivityRow: View {
    let status: ThreadStatusState
    let openTask: (_ taskID: String) -> Void

    var body: some View {
        if let taskID = status.taskID {
            Button { openTask(taskID) } label: { row }
                .buttonStyle(.press(.row))
                .accessibilityHint("Shows the task's output")
        } else {
            row
        }
    }

    private var row: some View {
        StageRow(mark: status.mark, helpers: status.helpers) {
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
                    ShimmerText(text: status.text)
                        .lineLimit(1)
                    if let since = status.since {
                        TimelineView(.periodic(from: since, by: 1)) { context in
                            Text(Formats.clock(context.date.timeIntervalSince(since)))
                                .type(.caption, weight: .medium)
                                .monospacedDigit()
                                .foregroundStyle(Palette.textTertiary)
                        }
                    }
                }
                if let line = status.line {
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
        .accessibilityElement(children: .combine)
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
