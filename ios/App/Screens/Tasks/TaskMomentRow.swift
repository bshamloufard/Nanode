import SwiftUI

/// A line of the timeline where a background task ended (or started with
/// no step of its own to say so). Quiet, like the other one-line entries,
/// but a button: the task's output is one tap away. Only a failure takes a
/// hue, and only on its mark.
struct TaskMomentRow: View {
    let state: TaskMomentState
    let open: (_ taskID: String) -> Void

    var body: some View {
        Button { open(state.taskID) } label: {
            HStack(spacing: Spacing.s) {
                Image(systemName: symbol)
                    .icon(.micro, weight: .bold)
                    .foregroundStyle(failed ? Tone.failed.color : Palette.textFaint)
                    .frame(width: 12)
                    .accessibilityHidden(true)
                Text(DisplayText.line(state.text, limit: 200))
                    .type(.caption)
                    .foregroundStyle(failed ? Palette.textSecondary : Palette.textTertiary)
                    .multilineTextAlignment(.leading)
                    .lineLimit(2)
                Image(systemName: "chevron.right")
                    .icon(.micro)
                    .foregroundStyle(Palette.textFaint)
                    .accessibilityHidden(true)
            }
            .frame(maxWidth: .infinity, minHeight: Layout.tapTarget, alignment: .leading)
        }
        .buttonStyle(.press(.row))
        // The row's own height is a line; the target reaches past it.
        .padding(.vertical, -(Layout.tapTarget - 16) / 2)
        .accessibilityElement(children: .combine)
        .accessibilityHint("Shows the task's output")
    }

    private var failed: Bool {
        switch state.kind {
        case .ended(.failed), .ended(.timedOut): true
        default: false
        }
    }

    private var symbol: String {
        switch state.kind {
        case .started: "play.fill"
        case .ended(.finished): "checkmark"
        case .ended(.failed), .ended(.timedOut): "xmark"
        case .ended(.stopped): "stop.fill"
        case .ended(.lost), .ended(.running): "minus"
        }
    }
}
