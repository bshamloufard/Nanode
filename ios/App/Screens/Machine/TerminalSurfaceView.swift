import OSLog
import SwiftTerm
import SwiftUI
import UIKit

/// The emulator: SwiftTerm's `TerminalView`, held to the rules of handoff
/// section 6 ("What the emulator must not honour") and section 8, items 6
/// and 7.
///
/// - What the machine prints passes `TerminalOutputFilter` first (in the
///   model's `TerminalPipe`): no image sequence reaches the emulator.
/// - Its answers to what the machine printed pass `TerminalResponseFilter`
///   (cursor position, device attributes, sizes and mode reports only).
///   A paste comes out of the emulator by the same door; it alone passes
///   unfiltered, while the view's own paste call runs (SwiftTerm has
///   already cleaned it: ESC, DEL and the tty's control bytes become
///   spaces, so a pasted "end of paste" marker cannot end the paste).
/// - The clipboard: an OSC 52 read gets nothing (the delegate answers
///   nil), an OSC 52 write is ignored (the delegate does nothing), the
///   kitty clipboard protocol has no capability; the Paste menu item asks
///   first through the host.
/// - Links (OSC 8, and links found in the text) open nothing: a tap hands
///   the target to the host, which shows it and opens http(s) outside the
///   app only on a confirmation.
/// - Bytes are kept only in its in-memory grid and scrollback; nothing is
///   logged (no logging of its own; SwiftTerm's `print` diagnostics carry
///   no output bytes) or written to disk; no state restoration.
final class GuardedTerminalView: TerminalView {
    /// A terminal that takes no touches (docked, or behind the screen)
    /// takes no keyboard either. UIKit hands the keyboard back to a view
    /// that lost it when a view above it stopped taking touches, once
    /// that view takes them again: this refuses it.
    override var canBecomeFirstResponder: Bool { isUserInteractionEnabled }

    /// Answers the filter let through, then the keyboard's bytes: both go
    /// to the host by the delegate. Here only the answers.
    var onResponseVerdicts: (([TerminalResponseFilter.Verdict]) -> Void)?
    /// The Paste menu item: the host asks first.
    var onPaste: ((String) -> Void)?
    /// Tells the paste (SwiftTerm sends it synchronously from inside
    /// `paste(text:)`, on the main thread) from the answers.
    private let gate = TerminalSendGate()

    /// Pastes through SwiftTerm's own encoding (bracketed when the program
    /// asked for it, cleaned either way); the result passes unfiltered.
    func paste(text: String) {
        gate.paste { pasteText(text) }
    }

    nonisolated override func send(source: Terminal, data: ArraySlice<UInt8>) {
        // The paste as it is; answers through the filter.
        let (allowed, verdicts) = gate.route(Array(data), onMainThread: Thread.isMainThread)
        if !verdicts.isEmpty {
            let report = verdicts
            DispatchQueue.main.async { [weak self] in
                MainActor.assumeIsolated { self?.onResponseVerdicts?(report) }
            }
        }
        guard !allowed.isEmpty else { return }
        super.send(source: source, data: allowed[...])
    }

    @objc override func paste(_ sender: Any?) {
        guard let text = UIPasteboard.general.string, !text.isEmpty else { return }
        onPaste?(text)
    }
}

private extension SwiftUI.Color {
    /// The colour's sRGB components, clipped to the gamut: the emulator
    /// keeps its colours as plain red, green and blue.
    var sRGB: (red: Double, green: Double, blue: Double) {
        let resolved = resolve(in: EnvironmentValues())
        func clip(_ value: Float) -> Double { Double(min(max(value, 0), 1)) }
        return (clip(resolved.red), clip(resolved.green), clip(resolved.blue))
    }

    /// For the emulator's colour table.
    var terminalColor: SwiftTerm.Color {
        let c = sRGB
        func wide(_ value: Double) -> UInt16 { UInt16((value * 65535).rounded()) }
        return SwiftTerm.Color(red: wide(c.red), green: wide(c.green), blue: wide(c.blue))
    }

    /// In plain sRGB, which the emulator reads its components back from.
    var terminalUIColor: UIColor {
        let c = sRGB
        return UIColor(red: c.red, green: c.green, blue: c.blue, alpha: 1)
    }
}

/// The emulator on screen, fed through the model's `TerminalPipe`.
struct TerminalSurfaceView: UIViewRepresentable {
    let pipe: TerminalPipe
    let actions: TerminalActions
    /// In front: takes touches and the keyboard. Otherwise it only shows.
    let interactive: Bool
    /// A link was tapped: the host shows its target first.
    let openLink: (String) -> Void
    /// Paste from the menu or the key row: the host may ask first.
    let paste: (String) -> Void
    /// The control key latch was released by a key.
    let controlReleased: () -> Void

    func makeUIView(context: Context) -> GuardedTerminalView {
        var options = TerminalOptions(
            termName: "xterm-256color", scrollback: 2_000, enableSixelReported: false,
            // Zero storage turns the kitty graphics protocol off, answers included.
            kittyGraphics: KittyGraphicsConfiguration(storageLimitBytesPerScreen: 0),
            featureReport: nil, maximumOscBytes: 1 << 20, kittyClipboardPolicy: [])
        options.enableOsc8Hyperlinks = true
        let view = GuardedTerminalView(frame: .zero, font: Self.font, options: options)
        view.terminalDelegate = context.coordinator
        // The app's own greys and signals, not the emulator's stock table.
        view.installColors(TerminalPalette.ansi.map(\.terminalColor))
        view.nativeBackgroundColor = TerminalPalette.background.terminalUIColor
        view.nativeForegroundColor = TerminalPalette.foreground.terminalUIColor
        view.caretColor = TerminalPalette.caret.terminalUIColor
        view.selectedTextBackgroundColor = TerminalPalette.selection.terminalUIColor
        // Not `backgroundColor`: the emulator paints its background with its
        // layer and clears before it draws, so a view background (which
        // UIKit draws itself, into an opaque bitmap) leaves it on black.
        view.keyboardAppearance = .dark
        view.optionAsMetaKey = true
        // Touch has no hover: OSC 8 links are underlined and a tap hands
        // them to the host (links found in plain text are not tappable).
        view.linkHighlightMode = .always
        // The design's key row is below the terminal, not SwiftTerm's own.
        view.inputAccessoryView = nil
        view.onPaste = { text in context.coordinator.parent.paste(text) }
        view.onResponseVerdicts = { verdicts in Self.note(verdicts) }
        context.coordinator.view = view
        context.coordinator.observeControl(view)
        pipe.connect(context.coordinator)
        return view
    }

    func updateUIView(_ view: GuardedTerminalView, context: Context) {
        context.coordinator.parent = self
        view.isUserInteractionEnabled = interactive
        if !interactive && view.isFirstResponder { _ = view.resignFirstResponder() }
    }

    static func dismantleUIView(_ view: GuardedTerminalView, coordinator: Coordinator) {
        if view.isFirstResponder { _ = view.resignFirstResponder() }
        coordinator.parent.pipe.disconnect(coordinator)
    }

    func makeCoordinator() -> Coordinator { Coordinator(parent: self) }

    static var font: UIFont { .monospacedSystemFont(ofSize: 12.5, weight: .regular) }

    /// Debug builds say what the response filter decided, never the bytes.
    private static func note(_ verdicts: [TerminalResponseFilter.Verdict]) {
        #if DEBUG
        for verdict in verdicts {
            switch verdict {
            case .allow(let kind): logger.debug("terminal answer sent: \(kind, privacy: .public)")
            case .rewrite(let kind, _): logger.debug("terminal answer sent, rewritten: \(kind, privacy: .public)")
            case .drop(let kind): logger.notice("terminal answer dropped: \(kind, privacy: .public)")
            }
        }
        #endif
    }

    #if DEBUG
    private static let logger = Logger(subsystem: "dev.nanode.app", category: "terminal")
    #endif

    @MainActor
    final class Coordinator: NSObject, TerminalViewDelegate, TerminalSurface {
        var parent: TerminalSurfaceView
        weak var view: GuardedTerminalView?
        private var observer: NSObjectProtocol?

        init(parent: TerminalSurfaceView) { self.parent = parent }

        func observeControl(_ view: GuardedTerminalView) {
            observer = NotificationCenter.default.addObserver(
                forName: Notification.Name("SwiftTerm.TerminalView.controlModifierReset"), object: view, queue: .main
            ) { [weak self] _ in
                MainActor.assumeIsolated { self?.parent.controlReleased() }
            }
        }

        // MARK: TerminalSurface

        func feed(_ data: Data) {
            view?.feed(byteArray: ArraySlice(data))
        }

        func reset() {
            view?.resetToInitialState()
            view?.clearScrollback()
            // The CLI's clear as well: home, erase the screen and the scrollback.
            view?.feed(byteArray: ArraySlice(Array("\u{1b}[H\u{1b}[2J\u{1b}[3J".utf8)))
        }

        var gridSize: (cols: Int, rows: Int) {
            guard let view else { return (80, 24) }
            let size = view.terminalDimensions
            return (size.cols, size.rows)
        }

        // MARK: TerminalViewDelegate

        func send(source: TerminalView, data: ArraySlice<UInt8>) {
            parent.actions.send(Data(data))
        }

        func sizeChanged(source: TerminalView, newCols: Int, newRows: Int) {
            parent.actions.resize(newCols, newRows)
        }

        func setTerminalTitle(source: TerminalView, title: String) {}
        func hostCurrentDirectoryUpdate(source: TerminalView, directory: String?) {}
        func scrolled(source: TerminalView, position: Double) {}
        func rangeChanged(source: TerminalView, startY: Int, endY: Int) {}
        func bell(source: TerminalView) {}
        func iTermContent(source: TerminalView, content: ArraySlice<UInt8>) {}

        /// A link is shown first and opened only on a confirmation.
        func requestOpenLink(source: TerminalView, request: TerminalLinkRequest) {
            parent.openLink(request.link)
        }

        func requestOpenLink(source: TerminalView, link: String, params: [String: String]) {
            parent.openLink(link)
        }

        /// OSC 52 write: never touches the pasteboard.
        func clipboardCopy(source: TerminalView, content: Data) {}

        /// OSC 52 read: nothing is answered.
        func clipboardRead(source: TerminalView) -> Data? { nil }
    }
}

/// The key row's keys.
enum TerminalKey: String, Identifiable {
    case esc, tab, ctrl, left, up, down, right, pipe, slash, tilde, dash

    var id: String { rawValue }
    var label: String {
        switch self {
        case .esc: "esc"
        case .tab: "tab"
        case .ctrl: "ctrl"
        case .left: "←"
        case .up: "↑"
        case .down: "↓"
        case .right: "→"
        case .pipe: "|"
        case .slash: "/"
        case .tilde: "~"
        case .dash: "-"
        }
    }
    var spoken: String {
        switch self {
        case .esc: "Escape"
        case .tab: "Tab"
        case .ctrl: "Control"
        case .left: "Left arrow"
        case .up: "Up arrow"
        case .down: "Down arrow"
        case .right: "Right arrow"
        case .pipe: "Pipe"
        case .slash: "Slash"
        case .tilde: "Tilde"
        case .dash: "Dash"
        }
    }
}

extension TerminalSurfaceView.Coordinator {
    /// A key from the key row, through the emulator (so the arrows follow
    /// the application's cursor mode and ctrl latches its next key).
    func press(_ key: TerminalKey) {
        guard let view else { return }
        switch key {
        case .esc: view.send([0x1b])
        case .tab: view.send([0x09])
        case .ctrl: view.controlModifier.toggle()
        case .left: view.sendKeyLeft()
        case .up: view.sendKeyUp()
        case .down: view.sendKeyDown()
        case .right: view.sendKeyRight()
        case .pipe: view.send(txt: "|")
        case .slash: view.send(txt: "/")
        case .tilde: view.send(txt: "~")
        case .dash: view.send(txt: "-")
        }
    }

    /// Pasted text, through the emulator's bracketed paste.
    func paste(_ text: String) {
        view?.paste(text: text)
    }

    func focus() {
        _ = view?.becomeFirstResponder()
    }
}
