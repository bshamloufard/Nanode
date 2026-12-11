import SwiftUI
import UIKit

/// The machine panel's terminal area: the switcher, the sentences about who
/// sees what is typed, the emulator, and in front the key row under it.
///
/// Docked, it only shows (a tap brings it in front); in front, it stands
/// in the screen's place, takes the keyboard, and leaves room in its top
/// bar for the screen's live tile, which the panel puts there. Wherever a
/// terminal is open, the sentences are on screen, every time.
struct TerminalPane: View {
    let state: TerminalPanelState
    let actions: TerminalActions
    let pipe: TerminalPipe
    /// The panel is settled on screen and the app is active.
    let onScreen: Bool
    @Binding var inFront: Bool

    @State private var pendingLink: String?
    @State private var pendingPaste: String?
    @State private var ctrlLatched = false
    @Environment(\.openURL) private var openURL

    var body: some View {
        VStack(spacing: Spacing.s) {
            pane
            if inFront {
                // On the panel's edge, where the machine's key row sits.
                keyRow
                    .padding(.horizontal, Layout.edge - Layout.sheetInset)
                    .transition(.opacity)
            }
        }
        .onAppear { actions.visible(onScreen) }
        .onDisappear { actions.visible(false) }
        .onChange(of: onScreen) { _, now in actions.visible(now) }
        .onChange(of: state.expandRequest) { _, _ in inFront = true }
        .onChange(of: inFront) { _, front in
            if front {
                Task {
                    try? await Task.sleep(for: .milliseconds(350))
                    pipe.focus()
                }
            } else {
                ctrlLatched = false
            }
        }
        .linkConfirmation($pendingLink) { url in openURL(url) }
        .confirmationDialog(
            "Paste into the terminal?",
            isPresented: Binding(get: { pendingPaste != nil }, set: { if !$0 { pendingPaste = nil } }),
            titleVisibility: .visible,
            presenting: pendingPaste
        ) { text in
            Button("Paste \(Self.lineCount(text)) lines") { pipe.paste(text) }
            Button("Cancel", role: .cancel) {}
        } message: { text in
            Text("A shell runs each line as it arrives. \(Self.lineCount(text)) lines, \(text.utf8.count) bytes.")
        }
    }

    private var pane: some View {
        VStack(spacing: 0) {
            topBar
                .padding(.leading, Spacing.s)
                .padding(.trailing, inFront ? ScreenTile.inset : Spacing.s)
                .padding(.top, Spacing.s)
            sentence
                .padding(.horizontal, Layout.cardPadding)
                .padding(.top, Spacing.xs)
                .padding(.bottom, Spacing.s)
            ZStack {
                TerminalSurfaceView(
                    pipe: pipe, actions: actions, interactive: inFront,
                    openLink: { link in pendingLink = link },
                    paste: { text in askPaste(text) },
                    controlReleased: { ctrlLatched = false })
                    .padding(.horizontal, Spacing.s)
                    .opacity(state.phase == .live ? 1 : 0.35)
                if !inFront {
                    // Docked: a tap brings it in front.
                    Color.clear
                        .contentShape(.rect)
                        .onTapGesture { inFront = true }
                        .accessibilityElement()
                        .accessibilityLabel("\(state.selectedTitle). Brings the terminal in front")
                        .accessibilityAddTraits(.isButton)
                }
                phaseOverlay
            }
            .padding(.bottom, Spacing.s)
        }
        .frame(maxHeight: .infinity)
        .background(Palette.backdrop, in: .rounded(Radius.card))
        .outlined(in: .rounded(Radius.card))
    }

    // MARK: Top bar

    private var topBar: some View {
        HStack(alignment: .top, spacing: Spacing.s) {
            Menu {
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
            } label: {
                HStack(spacing: Spacing.s) {
                    StatusDot(color: dotColor, pulsing: isOpening)
                    ChipLabel(text: state.selectedTitle, systemImage: "terminal", chevron: .upDown)
                        .chipContent()
                }
                .chip()
            }
            .accessibilityLabel("Terminal: \(state.selectedTitle). Switch terminals or open a new one")

            Spacer(minLength: 0)

            if inFront {
                // The screen's live tile sits here, centred on the row;
                // the panel draws it, and a tap on it brings the screen back.
                Color.clear
                    .frame(width: ScreenTile.size.width, height: ScreenTile.size.height)
                    .padding(.vertical, (Layout.tapTarget - ScreenTile.size.height) / 2)
            } else {
                IconButton("arrow.up.left.and.arrow.down.right", label: "Terminal in front", surface: .fill) {
                    inFront = true
                }
            }
        }
    }

    /// Wherever a terminal is open, every time.
    private var sentence: some View {
        VStack(alignment: .leading, spacing: Spacing.xxs) {
            Text("Runs as the agent's user, so the agent sees what you type.")
            if state.isAgent {
                Text("A program left running here blocks the agent's next command.")
            }
        }
        .type(.caption)
        .foregroundStyle(Palette.textSecondary)
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
    }

    private var isOpening: Bool {
        switch state.phase {
        case .opening, .connecting: true
        default: false
        }
    }

    private var dotColor: Color {
        switch state.phase {
        case .live: Tone.done.color
        // Grey while it connects, as the connection pill is: blue is the agent working.
        case .opening, .connecting: Palette.textSecondary
        case .stopped, .asleep: Palette.textFaint
        case .idle: Palette.textFaint
        }
    }

    // MARK: Phase

    @ViewBuilder
    private var phaseOverlay: some View {
        switch state.phase {
        case .opening(let wakes):
            message(wakes ? "Starting the machine…" : "Opening the terminal…", progress: true)
        case .asleep:
            card {
                VStack(spacing: Spacing.s) {
                    line("The machine isn't running.", progress: false)
                    Button("Start the machine", action: actions.wake)
                        .buttonStyle(.action(.secondary, size: .small))
                }
            }
        case .connecting:
            message("Waiting for the connection…", progress: true)
        case .stopped(let text, let retry):
            VStack(spacing: Spacing.s) {
                message(text, progress: false)
                if retry {
                    Button("Open again", action: actions.retry)
                        .buttonStyle(.action(.secondary, size: .small))
                }
            }
        case .live, .idle:
            EmptyView()
        }
    }

    private func message(_ text: String, progress: Bool) -> some View {
        card { line(text, progress: progress) }
    }

    private func line(_ text: String, progress: Bool) -> some View {
        HStack(spacing: Spacing.s) {
            if progress { Spinner() }
            Text(text)
                .type(.subtitle)
                .foregroundStyle(Palette.textStrong)
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private func card(@ViewBuilder _ content: () -> some View) -> some View {
        content()
            .padding(.horizontal, Layout.cardPadding)
            .padding(.vertical, Spacing.m)
            // Opaque enough to read over whatever the terminal last drew.
            .background(Palette.card, in: .rounded(Radius.row))
            .padding(.horizontal, Layout.edge)
    }

    // MARK: Key row (in front)

    private var keyRow: some View {
        KeyRow {
            keys([.esc, .tab, .ctrl])
            ArrowKey(press: { pipe.press($0.terminalKey) })
            keys([.pipe, .slash, .tilde, .dash])
            KeyCap(systemImage: "doc.on.clipboard", spoken: "Paste") {
                if let text = UIPasteboard.general.string, !text.isEmpty { askPaste(text) }
            }
        }
    }

    private func keys(_ keys: [TerminalKey]) -> some View {
        ForEach(keys) { key in
            KeyCap(key.label, spoken: key.spoken, latched: key == .ctrl && ctrlLatched) {
                if key == .ctrl { ctrlLatched.toggle() }
                pipe.press(key)
            }
        }
    }

    /// More than a few lines: asked first.
    private func askPaste(_ text: String) {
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
