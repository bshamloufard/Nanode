import SwiftUI

// MARK: - What was asked

/// Something the agent was given to answer, on the right: the user's own
/// words, or what stood in for them (CI, a schedule). Long words show their
/// beginning, and the rest on a tap.
private struct AskBubble<Above: View, Below: View>: View {
    let text: String
    /// The user's words stand a step nearer than a machine's.
    var isUsers = true
    var isDropped = false
    let isOpen: Bool
    let open: () -> Void
    @ViewBuilder var above: Above
    @ViewBuilder var below: Below

    var body: some View {
        VStack(alignment: .trailing, spacing: Spacing.s - Spacing.xxs) {
            above
            FoldedText(text: text, isDropped: isDropped, isOpen: isOpen, open: open)
                .padding(.horizontal, Layout.cardPadding)
                .padding(.vertical, Spacing.m)
                // A card's corners, with the tail corner tucked in.
                .background(
                    isUsers ? Palette.raised : Palette.card,
                    in: UnevenRoundedRectangle(
                        topLeadingRadius: Radius.card, bottomLeadingRadius: Radius.card,
                        bottomTrailingRadius: Spacing.s, topTrailingRadius: Radius.card,
                        style: .continuous
                    )
                )
            below
        }
        .padding(.leading, 56)
        .frame(maxWidth: .infinity, alignment: .trailing)
    }
}

/// Words that stop at a dozen lines until they are asked for.
private struct FoldedText: View {
    let text: String
    let isDropped: Bool
    let isOpen: Bool
    let open: () -> Void

    private static let lines = 12
    @State private var hidesMore = false

    /// Only words that could run past the limit are measured.
    private var mayFold: Bool { text.count > 300 || text.count(where: \.isNewline) >= Self.lines }

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            Text(text)
                .type(.body)
                .lineSpacing(3)
                .foregroundStyle(isDropped ? Palette.textSecondary : Palette.text)
                .strikethrough(isDropped, color: Palette.textFaint)
                .folded(to: mayFold ? Self.lines : nil, isOpen: isOpen) { hidesMore = $0 }
                .textSelection(.enabled)
            if hidesMore, !isOpen {
                Button("Show more", action: open)
                    .type(.label)
                    .foregroundStyle(Palette.textTertiary)
                    .buttonStyle(.press())
                    // The words go on where it stood.
                    .transition(.identity)
            }
        }
    }
}

/// The user's message. A steer carries a small mark; a message not yet
/// heard says so; one that never was says why.
struct UserBubble: View {
    let state: UserMessageState
    let isOpen: Bool
    let open: () -> Void

    var body: some View {
        AskBubble(text: state.text, isDropped: state.fate.isDropped, isOpen: isOpen, open: open) {
            if state.isSteer, state.fate == .waiting {
                BubbleNote("Steer", systemImage: "arrow.turn.down.right")
                    .accessibilityLabel("Sent as a steer")
            }
        } below: {
            FateLine(fate: state.fate)
        }
    }
}

/// An input from outside: what happened, where it came from over it, and
/// under it the run it is about and the prompt it became. The run's link
/// opens only on an explicit tap.
struct TriggerRow: View {
    let state: TriggerState
    /// What the reader has opened: the words, the prompt.
    let opened: Set<String>
    let toggle: (_ id: String) -> Void
    @Environment(\.openURL) private var openURL

    private var promptID: String { "\(state.id).prompt" }

    var body: some View {
        let promptOpen = opened.contains(promptID)
        AskBubble(
            text: state.summary, isUsers: false, isDropped: state.fate.isDropped,
            isOpen: opened.contains(state.id), open: { toggle(state.id) }
        ) {
            BubbleNote(state.source, systemImage: symbol)
        } below: {
            FateLine(fate: state.fate)
            if state.runURL != nil || state.prompt != nil {
                VStack(alignment: .trailing, spacing: 0) {
                    HStack(spacing: Spacing.l) {
                        if state.prompt != nil {
                            DisclosureButton("Prompt", expanded: promptOpen) { toggle(promptID) }
                                .accessibilityHint(promptOpen ? "Hides what the agent was told" : "Shows what the agent was told")
                        }
                        if let url = state.runURL { run(url) }
                    }
                    // The targets reach past the words: the line keeps a line's room.
                    .padding(.vertical, -Spacing.m)
                    Blind {
                        if promptOpen, let prompt = state.prompt {
                            Text(prompt)
                                .type(.subtitle)
                                .lineSpacing(3)
                                .foregroundStyle(Palette.textSecondary)
                                .textSelection(.enabled)
                                .fixedSize(horizontal: false, vertical: true)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .panel()
                                .padding(.top, Spacing.s)
                                .transition(.opacity)
                        }
                    }
                }
            }
        }
    }

    private func run(_ url: URL) -> some View {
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

    private var symbol: String {
        switch state.source {
        case "CI": "checklist"
        case "Schedule": "clock"
        case "Recovery": "arrow.clockwise"
        case "Thread": "arrow.turn.down.right"
        default: "bolt"
        }
    }
}

private extension InputFate {
    var isDropped: Bool {
        if case .cancelled = self { return true }
        return false
    }
}

/// What happened to an input, when it is not simply "taken".
private struct FateLine: View {
    let fate: InputFate

    var body: some View {
        switch fate {
        case .taken, .sent: EmptyView()
        case .waiting: BubbleNote("Waiting for the agent", systemImage: "clock")
        case .waitingForWake: BubbleNote("Will be delivered when the thread wakes", systemImage: "moon.zzz")
        case .cancelled(let reason): BubbleNote(reason, systemImage: "xmark.circle")
        }
    }
}

/// A few quiet words over or under a bubble.
private struct BubbleNote: View {
    let text: String
    let systemImage: String

    init(_ text: String, systemImage: String) {
        self.text = text
        self.systemImage = systemImage
    }

    var body: some View {
        Label(text, systemImage: systemImage)
            .labelStyle(.titleAndIcon)
            .type(.caption)
            .imageScale(.small)
            .foregroundStyle(Palette.textTertiary)
            .padding(.horizontal, Spacing.xs)
    }
}

// MARK: - What the agent says

/// The agent's words: streamed in, set as Markdown.
struct AgentTextRow: View {
    let state: AgentTextState

    var body: some View {
        MarkdownText(source: state.streaming ? MarkdownBlocks.arriving(state.text) : state.text)
            .animation(nil, value: state.text)
    }
}

// MARK: - Notes

/// Something Nanode has to say. A warning or an error is told by its mark
/// and by a brighter line, never by a box.
struct NoticeRow: View {
    let state: NoticeState

    var body: some View {
        MomentRow(text: state.text, isLoud: state.level != .info, lines: 8) {
            Image(systemName: icon)
                .icon(.small, weight: .medium)
                .foregroundStyle(color)
        }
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
