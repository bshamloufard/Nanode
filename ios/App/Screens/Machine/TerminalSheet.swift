import SwiftUI
import UIKit

/// A terminal in the thread's machine: for the rare time a word to the
/// agent will not do. It is the last thing in the machine menu, and where a
/// command's "Open in terminal" leads.
///
/// Who sees what is typed is said over it, every time (handoff 8, item 7).
struct TerminalSheet: View {
    let state: TerminalPanelState
    let actions: TerminalActions
    let pipe: TerminalPipe

    @State private var hands = TerminalHands()
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        NavigationStack {
            VStack(alignment: .leading, spacing: Spacing.m) {
                sentences
                emulator
            }
            .padding(.horizontal, Layout.pageMargin)
            .safeAreaBar(edge: .bottom, spacing: Spacing.s) { bar.floatingBarInset() }
            .background(TerminalPalette.background)
            .navigationTitle(state.selectedTitle)
            .navigationBarTitleDisplayMode(.inline)
            .toolbarTitleMenu { terminals }
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button(role: .close) { dismiss() }
                }
            }
        }
        .terminalQuestions(hands, pipe: pipe)
        // What is typed here is nobody's to see in the app switcher.
        .overlay {
            if scenePhase != .active { Palette.background.ignoresSafeArea() }
        }
        .onChange(of: scenePhase == .active, initial: true) { _, active in actions.visible(active) }
        .onDisappear { actions.visible(false) }
        .appSheet()
    }

    @ViewBuilder private var terminals: some View {
        ForEach(state.terminals) { tab in
            Button {
                actions.select(tab.id)
            } label: {
                if tab.id == state.selectedID {
                    Label(tab.title, systemImage: "checkmark")
                } else {
                    Text(tab.title)
                }
            }
        }
        Divider()
        Button("New terminal", systemImage: "plus") { actions.newTerminal() }
    }

    private var sentences: some View {
        VStack(alignment: .leading, spacing: Spacing.xxs) {
            Text("Runs as the agent's user, so the agent sees what you type.")
            if state.isAgent {
                Text("A program left running here blocks the agent's next command.")
            }
        }
        .type(.caption)
        .foregroundStyle(Palette.textSecondary)
        .fixedSize(horizontal: false, vertical: true)
        .accessibilityElement(children: .combine)
    }

    private var emulator: some View {
        TerminalSurfaceView(
            pipe: pipe, actions: actions,
            openLink: { link in hands.pendingLink = link },
            paste: { text in hands.paste(text, into: pipe) },
            controlReleased: { hands.ctrlLatched = false })
            .opacity(state.phase == .live ? 1 : 0.35)
            .overlay {
                if let said {
                    HStack(spacing: Spacing.s) {
                        if said.busy { Spinner() }
                        Text(said.text)
                            .type(.subtitle)
                            .foregroundStyle(Palette.textStrong)
                            .multilineTextAlignment(.center)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .padding(.horizontal, Layout.cardPadding)
                    .padding(.vertical, Spacing.m)
                    // Opaque, to read over whatever the terminal last drew.
                    .background(Palette.card, in: .rounded(Radius.row))
                }
            }
    }

    private var said: (text: String, busy: Bool)? {
        switch state.phase {
        case .opening(let wakes): (wakes ? "Starting the machine…" : "Opening the terminal…", true)
        case .asleep: ("The machine isn't running.", false)
        case .connecting: ("Waiting for the connection…", true)
        case .stopped(let text, _): (text, false)
        case .live, .idle: nil
        }
    }

    /// Its keys, or the way back to having a terminal.
    @ViewBuilder private var bar: some View {
        switch state.phase {
        case .asleep:
            MachineBar(title: "Start the machine", symbol: "power", action: actions.wake)
        case .stopped(_, retry: true):
            MachineBar(title: "Open again", symbol: "arrow.clockwise", action: actions.retry)
        default:
            TerminalKeys(pipe: pipe, hands: hands)
                .padding(.horizontal, Layout.barInset + Spacing.xxs)
                .floatingBar()
                .disabled(state.phase != .live)
        }
    }
}

/// What the sheet's parts share while it is used.
@Observable
private final class TerminalHands {
    var pendingLink: String?
    var pendingPaste: String?
    var ctrlLatched = false

    /// More than a few lines: asked first.
    func paste(_ text: String, into pipe: TerminalPipe) {
        if Self.lineCount(text) > 3 || text.utf8.count > 4_096 {
            pendingPaste = text
        } else {
            pipe.paste(text)
        }
    }

    static func lineCount(_ text: String) -> Int {
        text.split(separator: "\n", omittingEmptySubsequences: false).count
    }
}

// MARK: - Its keys

/// The keys a phone's keyboard does not have.
private struct TerminalKeys: View {
    let pipe: TerminalPipe
    let hands: TerminalHands

    var body: some View {
        KeyRow {
            keys([.esc, .tab, .ctrl])
            ArrowKey(press: { pipe.press($0.terminalKey) })
            keys([.pipe, .slash, .tilde, .dash])
            KeyCap(systemImage: "doc.on.clipboard", spoken: "Paste") {
                if let text = UIPasteboard.general.string, !text.isEmpty { hands.paste(text, into: pipe) }
            }
        }
    }

    private func keys(_ keys: [TerminalKey]) -> some View {
        ForEach(keys) { key in
            KeyCap(key.label, spoken: key.spoken, latched: key == .ctrl && hands.ctrlLatched) {
                if key == .ctrl { hands.ctrlLatched.toggle() }
                pipe.press(key)
            }
        }
    }
}

private extension ArrowKey.Direction {
    var terminalKey: TerminalKey {
        switch self {
        case .up: .up
        case .down: .down
        case .left: .left
        case .right: .right
        }
    }
}

// MARK: - What it asks first

private extension View {
    /// The terminal's two questions: before a link opens, and before a long
    /// paste goes in.
    func terminalQuestions(_ hands: TerminalHands, pipe: TerminalPipe) -> some View {
        modifier(TerminalQuestions(hands: hands, pipe: pipe))
    }
}

private struct TerminalQuestions: ViewModifier {
    @Bindable var hands: TerminalHands
    let pipe: TerminalPipe
    @Environment(\.openURL) private var openURL

    func body(content: Content) -> some View {
        content
            .linkConfirmation($hands.pendingLink) { url in openURL(url) }
            .confirmationDialog(
                "Paste into the terminal?",
                isPresented: Binding(get: { hands.pendingPaste != nil }, set: { if !$0 { hands.pendingPaste = nil } }),
                titleVisibility: .visible,
                presenting: hands.pendingPaste
            ) { text in
                Button("Paste \(TerminalHands.lineCount(text)) lines") { pipe.paste(text) }
                Button("Cancel", role: .cancel) {}
            } message: { text in
                Text("A shell runs each line as it arrives. \(TerminalHands.lineCount(text)) lines, \(text.utf8.count) bytes.")
            }
    }
}
