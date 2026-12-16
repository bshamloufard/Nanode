import SwiftUI

/// A point the thread passes that nobody said: the hour, a compaction, a
/// push, the machine's life. The user speaks on the right and the agent on
/// the left; these stand in the middle.
struct LandmarkRow: View {
    let state: LandmarkState
    /// The call behind it, up close.
    let open: (_ partID: String) -> Void

    var body: some View {
        if let step = state.step {
            Button { open(step.id) } label: { words.contentShape(.rect) }
                .buttonStyle(.press(.row))
                .accessibilityHint("Opens it")
        } else {
            words
        }
    }

    private var words: some View {
        Group {
            switch state.kind {
            case .time(let words):
                line(words)
            case .machine(let words):
                line(words)
            case .compacted(let before, let after):
                compaction(before: before, after: after)
            case .pushed(let repo, let branch, let commits):
                VStack(spacing: Spacing.xs) {
                    HStack(spacing: Spacing.s - Spacing.xxs) {
                        Image(systemName: "arrow.up")
                            .icon(.micro)
                            .foregroundStyle(Palette.textTertiary)
                            .accessibilityHidden(true)
                        Text("Pushed to \(branch)")
                            .type(.label)
                            .foregroundStyle(Palette.textSecondary)
                        if state.step != nil {
                            Image(systemName: "chevron.right")
                                .icon(.micro)
                                .foregroundStyle(Palette.textFaint)
                                .accessibilityHidden(true)
                        }
                    }
                    Text([repo, commits].filter { !$0.isEmpty }.joined(separator: " · "))
                        .type(.monoSmall)
                        .foregroundStyle(Palette.textTertiary)
                }
            }
        }
        .multilineTextAlignment(.center)
        .frame(maxWidth: .infinity)
        .accessibilityElement(children: .combine)
    }

    private func line(_ words: String) -> some View {
        Text(words)
            .type(.caption, weight: .medium)
            .foregroundStyle(Palette.textTertiary)
    }

    /// The agent had filled its memory, so it wrote itself a summary and
    /// went on from that. What is above this point is all still here; it is
    /// the agent that now holds less of it, which is worth a line right
    /// across the page.
    private func compaction(before: Int64, after: Int64) -> some View {
        VStack(spacing: Spacing.s - Spacing.xxs) {
            HStack(spacing: Spacing.m) {
                RowDivider(inset: 0)
                Text("Conversation compacted")
                    .type(.label)
                    .foregroundStyle(Palette.textSecondary)
                    .fixedSize()
                RowDivider(inset: 0)
            }
            Text("The agent summarized \(Self.size(before)) tokens into \(Self.size(after)) and carried on.")
                .type(.caption)
                .lineSpacing(2)
                .foregroundStyle(Palette.textTertiary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    /// "171K": past ten thousand, the hundreds say nothing.
    private static func size(_ tokens: Int64) -> String {
        Formats.short(tokens < 10_000 ? tokens : (tokens + 500) / 1_000 * 1_000)
    }
}
