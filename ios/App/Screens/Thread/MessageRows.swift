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
    let hold: (HeldMessage) -> Void
    @ViewBuilder var above: Above
    @ViewBuilder var below: Below

    @State private var size = CGSize.zero

    /// Its own words never reach the left side, where the agent's start.
    private static var clear: CGFloat { 56 }

    var body: some View {
        let words = MessageBubble.Words(text: text, isUsers: isUsers, isDropped: isDropped, isOpen: isOpen)
        VStack(alignment: .trailing, spacing: Spacing.snug) {
            above
            MessageBubble(words: words, open: open)
                .onGeometryChange(for: CGSize.self, of: \.size) { size = $0 }
                .gesture(RestingFinger { hold(HeldMessage(bubble: words, frame: CGRect(origin: $0, size: size))) })
                .accessibilityAction(named: "Copy") { UIPasteboard.general.string = text }
            below
        }
        .padding(.leading, Self.clear)
        .frame(maxWidth: .infinity, alignment: .trailing)
    }
}

/// The bubble itself, on the page and held.
struct MessageBubble: View {
    struct Words: Equatable {
        let text: String
        let isUsers: Bool
        let isDropped: Bool
        let isOpen: Bool
    }

    let words: Words
    var open: () -> Void = {}

    var body: some View {
        FoldedText(text: words.text, isDropped: words.isDropped, isOpen: words.isOpen, open: open)
            .padding(.horizontal, Layout.cardPadding)
            .padding(.vertical, Spacing.m)
            // A card's corners, with the tail corner tucked in.
            .background(
                words.isUsers ? Palette.raised : Palette.card,
                in: UnevenRoundedRectangle(
                    topLeadingRadius: Radius.card, bottomLeadingRadius: Radius.card,
                    bottomTrailingRadius: Spacing.s, topTrailingRadius: Radius.card,
                    style: .continuous
                )
            )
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
                .type(.body, leading: .prose)
                .foregroundStyle(isDropped ? Palette.textSecondary : Palette.text)
                .strikethrough(isDropped, color: Palette.textFaint)
                .folded(to: mayFold ? Self.lines : nil, isOpen: isOpen) { hidesMore = $0 }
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

/// The user's message. A steer says that it is one; a message not yet
/// heard says so; one that never was says why.
struct UserBubble: View {
    let state: UserMessageState
    let isOpen: Bool
    let open: () -> Void
    let hold: (HeldMessage) -> Void

    var body: some View {
        AskBubble(text: state.text, isDropped: state.fate.isDropped, isOpen: isOpen, open: open, hold: hold) {
            if state.isSteer, state.fate == .waiting {
                BubbleNote("Steer")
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
    let isOpen: (_ id: String) -> Bool
    let toggle: (_ id: String) -> Void
    let hold: (HeldMessage) -> Void
    @Environment(\.openURL) private var openURL

    private var promptID: String { "\(state.id).prompt" }

    var body: some View {
        let promptOpen = isOpen(promptID)
        AskBubble(
            text: state.summary, isUsers: false, isDropped: state.fate.isDropped,
            isOpen: isOpen(state.id), open: { toggle(state.id) }, hold: hold
        ) {
            BubbleNote(state.source)
        } below: {
            FateLine(fate: state.fate)
            if state.runURL != nil || state.prompt != nil {
                VStack(alignment: .trailing, spacing: 0) {
                    HStack(spacing: Spacing.l) {
                        if state.prompt != nil {
                            DisclosureButton("Prompt", expanded: promptOpen) { toggle(promptID) }
                                .accessibilityHint(
                                    promptOpen ? "Hides what the agent was told" : "Shows what the agent was told")
                        }
                        if let url = state.runURL { run(url) }
                    }
                    // The targets reach past the words: the line keeps a line's room.
                    .padding(.vertical, -Spacing.m)
                    Blind {
                        if promptOpen, let prompt = state.prompt {
                            Text(prompt)
                                .type(.subtitle, leading: .prose)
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
            openURL(url)  // routed to the thread's link confirmation
        } label: {
            Text(url.host() ?? "Run")
                .type(.label)
                .foregroundStyle(Palette.textSecondary)
                .frame(minHeight: Layout.tapTarget)
        }
        .buttonStyle(.press())
        .accessibilityLabel("Open the run at \(url.host() ?? "its host")")
    }
}

private extension MessageFate {
    var isDropped: Bool {
        if case .cancelled = self { return true }
        return false
    }
}

/// What happened to an input, when it is not simply "taken".
private struct FateLine: View {
    let fate: MessageFate

    var body: some View {
        switch fate {
        case .taken, .sent: EmptyView()
        case .waiting: BubbleNote("Waiting for the agent")
        case .waitingForWake: BubbleNote("Will be delivered when the thread wakes")
        case .cancelled(let reason): BubbleNote(reason)
        }
    }
}

/// A few quiet words over or under a bubble.
private struct BubbleNote: View {
    let text: String

    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text)
            .type(.caption)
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

/// Something Nanode has to say. A warning or an error is told by the colour
/// of its words, never by a box.
struct NoticeRow: View {
    let state: NoticeState

    var body: some View {
        MomentRow(text: state.text, tone: tone, lines: 8)
            .accessibilityLabel("\(levelName): \(state.text)")
    }

    private var tone: Tone? {
        switch state.level {
        case .info: nil
        case .warning: .user
        case .error: .failed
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
