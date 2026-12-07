import SwiftUI
import UIKit

/// The machine panel's terminal area: the switcher, the sentence about who
/// sees what is typed, the emulator, and at full height the key row.
///
/// Compact, it only shows (a tap opens it at full height); full height, it
/// takes the keyboard. Wherever a terminal is open, the sentence is on
/// screen, every time.
struct TerminalPane: View {
    let state: TerminalPanelState
    let actions: TerminalActions
    let pipe: TerminalPipe
    /// The panel is settled on screen and the app is active.
    let onScreen: Bool
    @Binding var fullHeight: Bool

    @State private var pendingLink: String?
    @State private var pendingPaste: String?
    @State private var ctrlLatched = false
    @State private var keyboardUp = false
    @Environment(\.openURL) private var openURL
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(spacing: 0) {
            topBar
                .padding(.horizontal, Spacing.s)
                .padding(.top, Spacing.s)
            sentence
                .padding(.horizontal, Layout.cardPadding)
                .padding(.top, Spacing.xs)
                .padding(.bottom, Spacing.s)
            ZStack {
                TerminalSurfaceView(
                    pipe: pipe, actions: actions, interactive: fullHeight,
                    openLink: { link in pendingLink = link },
                    paste: { text in askPaste(text) },
                    controlReleased: { ctrlLatched = false })
                    .padding(.horizontal, Spacing.s)
                    .opacity(state.phase == .live ? 1 : 0.35)
                if !fullHeight {
                    // Compact: a tap opens it at full height.
                    Color.clear
                        .contentShape(.rect)
                        .onTapGesture { expand() }
                        .accessibilityElement()
                        .accessibilityLabel("\(state.selectedTitle). Opens it at full height")
                        .accessibilityAddTraits(.isButton)
                }
                phaseOverlay
            }
            .padding(.bottom, Spacing.s)
            if fullHeight {
                keyRow
                    .padding(.horizontal, Spacing.s)
                    .padding(.bottom, Spacing.s)
                    .transition(.opacity.combined(with: .move(edge: .bottom)))
            }
        }
        .background(Palette.backdrop, in: .rounded(Radius.card))
        .outlined(in: .rounded(Radius.card))
        .onAppear { actions.visible(onScreen) }
        .onDisappear { actions.visible(false) }
        .onChange(of: onScreen) { _, now in actions.visible(now) }
        .onChange(of: state.expandRequest) { _, _ in expand() }
        .onChange(of: fullHeight) { _, full in
            if full {
                Task {
                    try? await Task.sleep(for: .milliseconds(350))
                    pipe.focus()
                    keyboardUp = true
                }
            } else {
                keyboardUp = false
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

    // MARK: Top bar

    private var topBar: some View {
        HStack(spacing: 8) {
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

            IconButton(
                fullHeight ? "arrow.down.right.and.arrow.up.left" : "arrow.up.left.and.arrow.down.right",
                label: fullHeight ? "Smaller terminal" : "Full-height terminal", surface: .fill
            ) {
                if fullHeight { collapse() } else { expand() }
            }
        }
    }

    /// Wherever a terminal is open, every time.
    private var sentence: some View {
        VStack(alignment: .leading, spacing: Spacing.xxs) {
            Text("Every terminal runs as the agent's user, so the agent can see what you type here.")
            if state.isAgent {
                Text("A program left running in the agent's terminal blocks the agent's next command.")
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
            message(wakes ? "Waking the machine…" : "Opening the terminal…", progress: true)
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

    // MARK: Key row (full height)

    private var keyRow: some View {
        HStack(spacing: Spacing.s) {
            KeyRow {
                ForEach(TerminalKey.allCases) { key in
                    KeyCap(key.label, spoken: key.spoken, latched: key == .ctrl && ctrlLatched) {
                        if key == .ctrl { ctrlLatched.toggle() }
                        pipe.press(key)
                    }
                }
                KeyCap(systemImage: "doc.on.clipboard", spoken: "Paste") {
                    if let text = UIPasteboard.general.string, !text.isEmpty { askPaste(text) }
                }
            }

            IconButton(
                keyboardUp ? "keyboard.chevron.compact.down" : "keyboard",
                label: keyboardUp ? "Hide the keyboard" : "Show the keyboard", surface: .fill, isOn: keyboardUp
            ) {
                if keyboardUp {
                    UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
                    keyboardUp = false
                } else {
                    pipe.focus()
                    keyboardUp = true
                }
            }
        }
        .padding(.horizontal, Spacing.s)
        .floatingBar()
    }

    // MARK: Actions

    private func expand() {
        withAnimation(Motion.dismiss(reduced: reduceMotion)) { fullHeight = true }
    }

    private func collapse() {
        UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
        withAnimation(Motion.dismiss(reduced: reduceMotion)) { fullHeight = false }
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
