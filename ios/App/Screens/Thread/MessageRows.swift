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
            VStack(alignment: .trailing, spacing: 6) {
                if state.isSteer {
                    Label("Steer", systemImage: "arrow.turn.down.right")
                        .labelStyle(.titleAndIcon)
                        .type(.caption, weight: .medium)
                        .foregroundStyle(Palette.blue.opacity(0.9))
                        .accessibilityLabel("Sent as a steer")
                }
                Text(state.text)
                    .type(.body)
                    .lineSpacing(3)
                    .foregroundStyle(Palette.text(cancelled ? 0.5 : 1))
                    .strikethrough(cancelled, color: Palette.text(0.3))
                    .textSelection(.enabled)
                    .padding(.horizontal, 16)
                    .padding(.vertical, 12)
                    .background(
                        Palette.userBubble,
                        in: UnevenRoundedRectangle(
                            topLeadingRadius: 22, bottomLeadingRadius: 22,
                            bottomTrailingRadius: 6, topTrailingRadius: 22,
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
                .modifier(FateStyle(color: Palette.text(0.45)))
        case .waitingForWake:
            Label("Will be delivered when the thread wakes", systemImage: "moon.zzz")
                .modifier(FateStyle(color: Palette.text(0.45)))
        case .cancelled(let reason):
            Label("Not delivered · \(reason)", systemImage: "xmark.circle")
                .modifier(FateStyle(color: Palette.text(0.4)))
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
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(state.source.uppercased())
                    .type(.monoTiny, weight: .semibold)
                    .foregroundStyle(Palette.text(0.6))
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(Palette.quietFill, in: .capsule)
                Text(state.summary)
                    .type(.rowTitle)
                    .foregroundStyle(Palette.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            HStack(spacing: 16) {
                if state.prompt != nil {
                    Button {
                        withAnimation(Motion.rise()) { expanded.toggle() }
                    } label: {
                        Label(expanded ? "Hide prompt" : "Show prompt",
                              systemImage: expanded ? "chevron.up" : "chevron.down")
                            .labelStyle(.titleAndIcon)
                            .imageScale(.small)
                            .frame(minHeight: 32)
                    }
                    .buttonStyle(.press(0.94))
                }
                if let url = state.runURL {
                    Button {
                        openURL(url) // routed to the thread's link confirmation
                    } label: {
                        Label(url.host() ?? "Run", systemImage: "arrow.up.right")
                            .labelStyle(.titleAndIcon)
                            .imageScale(.small)
                            .frame(minHeight: 32)
                    }
                    .buttonStyle(.press(0.94))
                    .accessibilityLabel("Open the run at \(url.host() ?? "its host")")
                }
            }
            .type(.label)
            .foregroundStyle(Palette.text(0.5))

            if expanded, let prompt = state.prompt {
                ScrollView {
                    Text(prompt)
                        .type(.monoSmall)
                        .foregroundStyle(Palette.text(0.6))
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(maxHeight: 220)
                .padding(.horizontal, 10)
                .padding(.vertical, 8)
                .background(Palette.background, in: .rect(cornerRadius: 10, style: .continuous))
                .transition(.rise)
            }
            FateLine(fate: state.fate)
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Palette.card, in: .rect(cornerRadius: 22, style: .continuous))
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
            VStack(alignment: .leading, spacing: 8) {
                Button {
                    withAnimation(Motion.rise()) { expanded.toggle() }
                } label: {
                    HStack(spacing: 5) {
                        Text(["Thought", state.durationText].compactMap { $0 }.joined(separator: " "))
                        Image(systemName: "chevron.right")
                            .font(.system(size: 10, weight: .semibold))
                            .rotationEffect(.degrees(expanded ? 90 : 0))
                    }
                    .type(.label)
                    .foregroundStyle(Palette.text(0.4))
                    .frame(minHeight: 28)
                    .contentShape(.rect)
                }
                .buttonStyle(.press(0.96))
                .disabled(state.text.isEmpty)
                .accessibilityHint(expanded ? "Hides the reasoning" : "Shows the reasoning")

                if expanded {
                    Text(state.text)
                        .type(.callout, weight: .regular)
                        .lineSpacing(3)
                        .foregroundStyle(Palette.text(0.55))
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
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Image(systemName: icon)
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(color)
                .accessibilityHidden(true)
            Text(state.text)
                .type(.subtitle, size: 13.5)
                .foregroundStyle(state.level == .info ? Palette.text(0.6) : Palette.text(0.85))
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.horizontal, state.level == .info ? 2 : 14)
        .padding(.vertical, state.level == .info ? 0 : 12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background {
            if state.level != .info {
                RoundedRectangle(cornerRadius: 16, style: .continuous).fill(color.opacity(0.09))
            }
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
        case .info: Palette.text(0.45)
        case .warning: Palette.amber
        case .error: Palette.red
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
        HStack(spacing: 10) {
            Capsule().fill(Palette.text(0.15)).frame(width: 12, height: 1)
            Text(state.text)
                .type(state.mono ? .monoSmall : .caption)
                .foregroundStyle(Palette.text(0.4))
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
            line(icon: "checkmark.circle.fill", color: Palette.green, title: "Done")
        case .stopped(let reason):
            line(icon: "stop.circle", color: Palette.text(0.5), title: reason)
        case .failed(let message):
            VStack(alignment: .leading, spacing: 6) {
                line(icon: "exclamationmark.circle.fill", color: Palette.red, title: "Failed")
                Text(message)
                    .type(.subtitle, size: 13.5)
                    .foregroundStyle(Palette.text(0.7))
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            }
            .padding(14)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Palette.red.opacity(0.08), in: .rect(cornerRadius: 16, style: .continuous))
        }
    }

    private func line(icon: String, color: Color, title: String) -> some View {
        HStack(spacing: 8) {
            Image(systemName: icon)
                .font(.system(size: 14, weight: .semibold))
                .foregroundStyle(color)
                .accessibilityHidden(true)
            Text(title)
                .type(.label, weight: .semibold)
                .foregroundStyle(color == Palette.text(0.5) ? Palette.text(0.6) : color)
            if let detail = state.detail {
                Text(detail)
                    .type(.label, weight: .regular)
                    .foregroundStyle(Palette.text(0.4))
            }
        }
        .accessibilityElement(children: .combine)
    }
}
