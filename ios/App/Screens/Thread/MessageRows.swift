import SwiftUI

// MARK: - User message

/// The user's bubble, on the right. A steer carries a small mark; a message
/// not yet taken says so; a cancelled one says why.
struct UserBubble: View {
    let state: UserMessageState

    private var cancelled: Bool {
        if case .cancelled = state.fate { return true }
        return false
    }

    var body: some View {
        HStack {
            Spacer(minLength: 56)
            VStack(alignment: .trailing, spacing: Spacing.xs) {
                if state.isSteer {
                    Label("Steer", systemImage: "arrow.turn.down.right")
                        .labelStyle(.titleAndIcon)
                        .type(.caption, weight: .medium)
                        .foregroundStyle(Palette.textTertiary)
                        .accessibilityLabel("Sent as a steer")
                }
                Text(state.text)
                    .type(.body)
                    .lineSpacing(3)
                    .foregroundStyle(cancelled ? Palette.textSecondary : Palette.text)
                    .strikethrough(cancelled, color: Palette.textFaint)
                    .textSelection(.enabled)
                    .padding(.horizontal, Layout.cardPadding)
                    .padding(.vertical, Spacing.m)
                    // A card's corners, with the tail corner tucked in.
                    .background(
                        Palette.raised,
                        in: UnevenRoundedRectangle(
                            topLeadingRadius: Radius.card, bottomLeadingRadius: Radius.card,
                            bottomTrailingRadius: Spacing.s, topTrailingRadius: Radius.card,
                            style: .continuous
                        )
                    )
                FateLine(fate: state.fate)
            }
        }
        .frame(maxWidth: .infinity, alignment: .trailing)
    }
}

/// What happened to an input, when it is not simply "taken".
struct FateLine: View {
    let fate: InputFate

    var body: some View {
        switch fate {
        case .taken:
            EmptyView()
        case .waiting:
            Label("Waiting for the agent", systemImage: "clock")
                .modifier(FateStyle(color: Palette.textTertiary))
        case .waitingForWake:
            Label("Will be delivered when the thread wakes", systemImage: "moon.zzz")
                .modifier(FateStyle(color: Palette.textTertiary))
        case .cancelled(let reason):
            Label("Not delivered · \(reason)", systemImage: "xmark.circle")
                .modifier(FateStyle(color: Palette.textTertiary))
        }
    }

    private struct FateStyle: ViewModifier {
        let color: Color
        func body(content: Content) -> some View {
            content
                .labelStyle(.titleAndIcon)
                .type(.caption)
                .foregroundStyle(color)
                .imageScale(.small)
        }
    }
}

// MARK: - Trigger

/// An input from outside (CI, a schedule): its summary, its source, the
/// prompt collapsed, and the run's link opened only on an explicit tap.
struct TriggerRow: View {
    let state: TriggerState
    @State private var expanded = false
    @Environment(\.openURL) private var openURL

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
                Text(state.source.uppercased())
                    .type(.monoTiny, weight: .semibold)
                    .foregroundStyle(Palette.textSecondary)
                    .padding(.horizontal, Spacing.s)
                    .padding(.vertical, Spacing.xxs)
                    .background(Palette.fill, in: .capsule)
                Text(state.summary)
                    .type(.rowTitle)
                    .foregroundStyle(Palette.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            HStack(spacing: Spacing.l) {
                if state.prompt != nil {
                    DisclosureButton(expanded ? "Hide prompt" : "Show prompt", expanded: expanded) {
                        withAnimation(Motion.rise()) { expanded.toggle() }
                    }
                }
                if let url = state.runURL {
                    Button {
                        openURL(url) // routed to the thread's link confirmation
                    } label: {
                        Label(url.host() ?? "Run", systemImage: "arrow.up.right")
                            .labelStyle(.titleAndIcon)
                            .imageScale(.small)
                            .type(.label)
                            .foregroundStyle(Palette.textSecondary)
                            .frame(minHeight: Layout.tapTarget)
                    }
                    .buttonStyle(.press())
                    .accessibilityLabel("Open the run at \(url.host() ?? "its host")")
                }
            }

            if expanded, let prompt = state.prompt {
                ScrollView {
                    Text(prompt)
                        .type(.monoSmall)
                        .foregroundStyle(Palette.textSecondary)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(maxHeight: 220)
                .well()
                .transition(.rise)
            }
            FateLine(fate: state.fate)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .card(padding: Layout.cardPadding)
    }
}

// MARK: - Reasoning

/// "Thinking" shimmers while the summary streams; after, a quiet "Thought 4s"
/// that expands to the summary.
struct ReasoningRow: View {
    let state: ReasoningState
    @State private var expanded = false

    var body: some View {
        if state.streaming {
            ShimmerText(text: "Thinking")
                .accessibilityLabel("Thinking")
        } else {
            VStack(alignment: .leading, spacing: Spacing.xs) {
                DisclosureButton(
                    ["Thought", state.durationText].compactMap { $0 }.joined(separator: " "), expanded: expanded
                ) {
                    withAnimation(Motion.rise()) { expanded.toggle() }
                }
                .disabled(state.text.isEmpty)
                .accessibilityHint(expanded ? "Hides the reasoning" : "Shows the reasoning")

                if expanded {
                    Text(state.text)
                        .type(.callout, weight: .regular)
                        .lineSpacing(3)
                        .foregroundStyle(Palette.textSecondary)
                        .textSelection(.enabled)
                        .transition(.rise)
                }
            }
        }
    }
}

// MARK: - Agent text

/// The agent's words: streamed in, rendered as inline Markdown.
struct AgentTextRow: View {
    let state: AgentTextState

    var body: some View {
        MarkdownText(source: state.text)
            .frame(maxWidth: .infinity, alignment: .leading)
            .animation(nil, value: state.text)
    }
}

// MARK: - Notice

struct NoticeRow: View {
    let state: NoticeState

    var body: some View {
        let line = HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
            Image(systemName: icon)
                .icon(.small)
                .foregroundStyle(color)
                .accessibilityHidden(true)
            Text(state.text)
                .type(.subtitle)
                .foregroundStyle(state.level == .info ? Palette.textSecondary : Palette.textStrong)
                .fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        Group {
            // A note is a quiet line; a warning or an error is a panel,
            // grey like any other, with its mark in the level's colour.
            if state.level == .info { line } else { line.panel() }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(levelName): \(state.text)")
    }

    private var icon: String {
        switch state.level {
        case .info: "info.circle"
        case .warning: "exclamationmark.triangle.fill"
        case .error: "xmark.octagon.fill"
        }
    }

    private var color: Color {
        switch state.level {
        case .info: Palette.textTertiary
        case .warning: Tone.user.color
        case .error: Tone.failed.color
        }
    }

    private var levelName: String {
        switch state.level {
        case .info: "Note"
        case .warning: "Warning"
        case .error: "Error"
        }
    }
}

// MARK: - Quiet

/// A quiet one-line entry: a state change, a push, a restore.
struct QuietRow: View {
    let state: QuietState

    var body: some View {
        HStack(spacing: Spacing.s) {
            Capsule().fill(Palette.textFaint).frame(width: 12, height: 1)
            Text(state.text)
                .type(state.mono ? .monoSmall : .caption)
                .foregroundStyle(Palette.textTertiary)
                .lineLimit(2)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
    }
}

// MARK: - Turn end

struct TurnEndRow: View {
    let state: TurnEndState

    var body: some View {
        switch state.outcome {
        case .completed:
            StatusLabel("Done", tone: .done, mark: .symbol("checkmark.circle.fill"), detail: state.detail)
        case .stopped(let reason):
            StatusLabel(reason, tone: .idle, mark: .symbol("stop.circle"), detail: state.detail)
        case .failed(let message):
            VStack(alignment: .leading, spacing: Spacing.xs) {
                StatusLabel("Failed", tone: .failed, mark: .symbol("exclamationmark.circle.fill"),
                            detail: state.detail)
                Text(message)
                    .type(.subtitle)
                    .foregroundStyle(Palette.textStrong)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .panel()
        }
    }
}
