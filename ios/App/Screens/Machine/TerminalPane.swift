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
                .padding(.horizontal, 12)
                .padding(.top, 10)
            sentence
                .padding(.horizontal, 14)
                .padding(.top, 6)
                .padding(.bottom, 8)
            ZStack {
                TerminalSurfaceView(
                    pipe: pipe, actions: actions, interactive: fullHeight,
                    openLink: { link in pendingLink = link },
                    paste: { text in askPaste(text) },
                    controlReleased: { ctrlLatched = false })
                    .padding(.horizontal, 8)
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
            .padding(.bottom, fullHeight ? 6 : 10)
            if fullHeight {
                keyRow
                    .padding(.horizontal, 8)
                    .padding(.bottom, 8)
                    .transition(.opacity.combined(with: .move(edge: .bottom)))
            }
        }
        .background(Palette.machineBackground, in: .rect(cornerRadius: 20, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 20, style: .continuous)
                .strokeBorder(Color.white.opacity(0.08), lineWidth: 1)
        }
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
        .confirmationDialog(
            "Open this link outside Nanode?",
            isPresented: Binding(get: { pendingLink != nil }, set: { if !$0 { pendingLink = nil } }),
            titleVisibility: .visible,
            presenting: pendingLink
        ) { link in
            if let url = Self.webURL(link) {
                Button("Open in Safari") { openURL(url) }
            }
            Button("Cancel", role: .cancel) {}
        } message: { link in
            Text(Self.webURL(link) == nil
                 ? "\(link)\n\nOnly web addresses open from the terminal."
                 : link)
        }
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
                HStack(spacing: 7) {
                    StatusDot(color: dotColor, size: 7, pulsing: isOpening)
                    Image(systemName: "terminal")
                        .font(.system(size: 12, weight: .semibold))
                    Text(state.selectedTitle)
                        .type(.label)
                        .lineLimit(1)
                    Image(systemName: "chevron.up.chevron.down")
                        .font(.system(size: 9, weight: .semibold))
                        .foregroundStyle(Palette.text(0.45))
                }
                .foregroundStyle(Palette.text)
                .padding(.horizontal, 12)
                .frame(height: 34)
                .background(Color.white.opacity(0.08), in: .capsule)
                .frame(minHeight: 44)
                .contentShape(.rect)
            }
            .accessibilityLabel("Terminal: \(state.selectedTitle). Switch terminals or open a new one")

            Spacer(minLength: 0)

            Button {
                if fullHeight { collapse() } else { expand() }
            } label: {
                Image(systemName: fullHeight ? "arrow.down.right.and.arrow.up.left" : "arrow.up.left.and.arrow.down.right")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(Palette.text)
                    .frame(width: 34, height: 34)
                    .background(Color.white.opacity(0.08), in: .circle)
                    .frame(width: 44, height: 44)
            }
            .buttonStyle(.press(0.88))
            .accessibilityLabel(fullHeight ? "Smaller terminal" : "Full-height terminal")
        }
    }

    /// Wherever a terminal is open, every time.
    private var sentence: some View {
        VStack(alignment: .leading, spacing: 3) {
            Text("Every terminal runs as the agent's user, so the agent can see what you type here.")
            if state.isAgent {
                Text("A program left running in the agent's terminal blocks the agent's next command.")
            }
        }
        .type(.caption)
        .foregroundStyle(Palette.text(0.5))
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
        case .live: Palette.green
        case .opening, .connecting: Palette.blue
        case .stopped: Palette.text(0.35)
        case .idle: Palette.text(0.3)
        }
    }

    // MARK: Phase

    @ViewBuilder
    private var phaseOverlay: some View {
        switch state.phase {
        case .opening(let wakes):
            message(wakes ? "Opening a terminal wakes the thread…" : "Opening the terminal…", progress: true)
        case .connecting:
            message("Waiting for the connection…", progress: true)
        case .stopped(let text, let retry):
            VStack(spacing: 10) {
                message(text, progress: false)
                if retry {
                    Button("Open again", action: actions.retry)
                        .buttonStyle(SecondaryButtonStyle(height: 36))
                }
            }
        case .live, .idle:
            EmptyView()
        }
    }

    private func message(_ text: String, progress: Bool) -> some View {
        HStack(spacing: 8) {
            if progress { ProgressView().controlSize(.small).tint(Palette.text(0.6)) }
            Text(text)
                .type(.subtitle)
                .foregroundStyle(Palette.text(0.75))
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(Color.black.opacity(0.55), in: .rect(cornerRadius: 14, style: .continuous))
        .padding(.horizontal, 20)
    }

    // MARK: Key row (full height)

    private var keyRow: some View {
        HStack(spacing: 6) {
            ScrollView(.horizontal) {
                HStack(spacing: 6) {
                    ForEach(TerminalKey.allCases) { key in
                        Button {
                            if key == .ctrl { ctrlLatched.toggle() }
                            pipe.press(key)
                        } label: {
                            let latched = key == .ctrl && ctrlLatched
                            Text(key.label)
                                .type(.label)
                                .fontDesign(.monospaced)
                                .foregroundStyle(latched ? Palette.onPrimary : Palette.text)
                                .frame(minWidth: 30)
                                .padding(.horizontal, 8)
                                .frame(height: 34)
                                .background(latched ? Palette.amber : Color.white.opacity(0.09),
                                            in: .rect(cornerRadius: 10, style: .continuous))
                                .frame(minHeight: 44)
                        }
                        .buttonStyle(.press(0.88))
                        .accessibilityLabel(key.spoken)
                        .accessibilityAddTraits(key == .ctrl && ctrlLatched ? .isSelected : [])
                    }
                    Button {
                        if let text = UIPasteboard.general.string, !text.isEmpty { askPaste(text) }
                    } label: {
                        Image(systemName: "doc.on.clipboard")
                            .font(.system(size: 13, weight: .semibold))
                            .foregroundStyle(Palette.text)
                            .frame(width: 40, height: 34)
                            .background(Color.white.opacity(0.09), in: .rect(cornerRadius: 10, style: .continuous))
                            .frame(minHeight: 44)
                    }
                    .buttonStyle(.press(0.88))
                    .accessibilityLabel("Paste")
                }
            }
            .scrollIndicators(.hidden)
            .frame(height: 44)

            Button {
                if keyboardUp {
                    UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
                    keyboardUp = false
                } else {
                    pipe.focus()
                    keyboardUp = true
                }
            } label: {
                Image(systemName: keyboardUp ? "keyboard.chevron.compact.down" : "keyboard")
                    .font(.system(size: 14, weight: .semibold))
                    .foregroundStyle(Palette.text)
                    .frame(width: 40, height: 40)
                    .background(Color.white.opacity(0.12), in: .circle)
                    .frame(width: 44, height: 44)
            }
            .buttonStyle(.press(0.88))
            .accessibilityLabel(keyboardUp ? "Hide the keyboard" : "Show the keyboard")
        }
        .padding(.horizontal, 6)
        .padding(.vertical, 4)
        .navGlass(in: .rect(cornerRadius: 26, style: .continuous))
    }

    // MARK: Actions

    private func expand() {
        withAnimation(Motion.navigation(reduced: reduceMotion, duration: 0.45)) { fullHeight = true }
    }

    private func collapse() {
        UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
        withAnimation(Motion.navigation(reduced: reduceMotion, duration: 0.45)) { fullHeight = false }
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

    /// http and https only.
    static func webURL(_ link: String) -> URL? {
        guard let url = URL(string: link.trimmingCharacters(in: .whitespacesAndNewlines)),
              let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https",
              url.host?.isEmpty == false else { return nil }
        return url
    }
}
