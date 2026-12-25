import Foundation
import SwiftTerm
import Testing

/// D1 and D6: which of the emulator's answers reach the shell, and the paste.
@Suite("Terminal answers and paste")
nonisolated struct TerminalResponseFilterTests {
    static func b(_ s: String) -> [UInt8] { Array(s.utf8) }

    struct Case: CustomTestStringConvertible, Sendable {
        let name: String
        let answer: String
        /// What goes to the shell (nil: dropped).
        let sent: String?
        var testDescription: String { name }
    }

    static let cases: [Case] = [
        Case(name: "cursor position", answer: "\u{1b}[12;5R", sent: "\u{1b}[12;5R"),
        Case(name: "DECXCPR", answer: "\u{1b}[?12;5;1R", sent: "\u{1b}[?12;5;1R"),
        Case(name: "DA1", answer: "\u{1b}[?65;20;1c", sent: "\u{1b}[?65;20;1c"),
        Case(name: "DA2", answer: "\u{1b}[>1;10;0c", sent: "\u{1b}[>1;10;0c"),
        Case(name: "status", answer: "\u{1b}[0n", sent: "\u{1b}[0n"),
        Case(name: "keyboard type (a constant)", answer: "\u{1b}[?27;1;0;0n", sent: "\u{1b}[?27;1;0;0n"),
        Case(name: "light or dark", answer: "\u{1b}[?997;1n", sent: nil),
        Case(name: "light or dark, 2", answer: "\u{1b}[?997;2n", sent: nil),
        Case(name: "on screen or not", answer: "\u{1b}[?999;0n", sent: nil),
        Case(name: "text area in characters", answer: "\u{1b}[8;24;80t", sent: "\u{1b}[8;24;80t"),
        Case(name: "screen in characters", answer: "\u{1b}[9;24;80t", sent: "\u{1b}[9;24;80t"),
        Case(name: "text area in pixels (CSI 14 t)", answer: "\u{1b}[4;600;800t", sent: nil),
        Case(name: "screen in pixels (CSI 15 t)", answer: "\u{1b}[5;600;800t", sent: nil),
        Case(name: "cell in pixels (CSI 16 t)", answer: "\u{1b}[6;16;10t", sent: nil),
        Case(name: "window position", answer: "\u{1b}[3;0;0t", sent: nil),
        Case(name: "window state", answer: "\u{1b}[1t", sent: nil),
        Case(name: "in-band resize: pixels to 0", answer: "\u{1b}[48;24;80;600;800t", sent: "\u{1b}[48;24;80;0;0t"),
        Case(name: "mode report", answer: "\u{1b}[?2004;1$y", sent: "\u{1b}[?2004;1$y"),
        Case(name: "kitty keyboard flags", answer: "\u{1b}[?0u", sent: "\u{1b}[?0u"),
        Case(name: "SGR mouse", answer: "\u{1b}[<0;10;5M\u{1b}[<0;10;5m", sent: "\u{1b}[<0;10;5M\u{1b}[<0;10;5m"),
        Case(name: "focus in and out", answer: "\u{1b}[I\u{1b}[O", sent: "\u{1b}[I\u{1b}[O"),
        Case(
            name: "click to move: arrows", answer: "\u{1b}[D\u{1b}[D\u{1b}[C\u{1b}[A\u{1b}[B",
            sent: "\u{1b}[D\u{1b}[D\u{1b}[C\u{1b}[A\u{1b}[B"),
        Case(name: "click to move: application arrows", answer: "\u{1b}OD\u{1b}OC", sent: "\u{1b}OD\u{1b}OC"),
        Case(name: "click to move: special keys", answer: "\u{1b}[1u\u{1b}[1;1u", sent: "\u{1b}[1u\u{1b}[1;1u"),
        Case(name: "arrows with a count are not keys", answer: "\u{1b}[5D", sent: nil),
        Case(name: "SS3 other than an arrow", answer: "\u{1b}OP", sent: nil),
        Case(name: "DECRQSS", answer: "\u{1b}P1$r0m\u{1b}\\", sent: "\u{1b}P1$r0m\u{1b}\\"),
        Case(name: "XTGETTCAP", answer: "\u{1b}P1+r544e=787465726d\u{1b}\\", sent: "\u{1b}P1+r544e=787465726d\u{1b}\\"),
        Case(name: "XTVERSION", answer: "\u{1b}P>|SwiftTerm(1.99.3)\u{1b}\\", sent: nil),
        Case(name: "title report", answer: "\u{1b}]l\u{1b}\\", sent: nil),
        Case(name: "colour report", answer: "\u{1b}]11;rgb:0000/0000/0000\u{1b}\\", sent: nil),
        Case(name: "clipboard read", answer: "\u{1b}]52;c;aGVsbG8=\u{07}", sent: nil),
        Case(name: "kitty graphics answer", answer: "\u{1b}_Gi=1;OK\u{1b}\\", sent: nil),
        Case(name: "plain text", answer: "rm -rf /\r", sent: nil),
        Case(
            name: "allowed and dropped together", answer: "\u{1b}[0n\u{1b}[?997;1n\u{1b}[12;5R",
            sent: "\u{1b}[0n\u{1b}[12;5R"),
    ]

    @Test(arguments: cases)
    func filters(_ c: Case) {
        let (allowed, _) = TerminalResponseFilter.filter(Self.b(c.answer))
        #expect(allowed == Self.b(c.sent ?? ""))
    }

    // MARK: SwiftTerm's real answers

    final class Shell: TerminalDelegate {
        var received: [UInt8] = []
        func send(source: Terminal, data: ArraySlice<UInt8>) { received += data }
        func showCursor(source: Terminal) {}
        func hideCursor(source: Terminal) {}
        func setTerminalTitle(source: Terminal, title: String) {}
        func setTerminalIconTitle(source: Terminal, title: String) {}
        func windowCommand(source: Terminal, command: Terminal.WindowManipulationCommand) -> [UInt8]? { nil }
        func sizeChanged(source: Terminal) {}
        func bufferActivated(source: Terminal) {}
        func cellSizeInPixels(source: Terminal) -> (width: Int, height: Int)? { (9, 18) }
    }

    /// Queries fed to SwiftTerm 1.99.3; its answers through the filter.
    @Test(arguments: [
        ("\u{1b}[6n", true), ("\u{1b}[5n", true), ("\u{1b}[c", true), ("\u{1b}[>c", true), ("\u{1b}[18t", true),
        ("\u{1b}[?996n", false), ("\u{1b}[?998n", false), ("\u{1b}[14t", false), ("\u{1b}[16t", false),
        ("\u{1b}[15t", false), ("\u{1b}[13t", false), ("\u{1b}[21t", false), ("\u{1b}]11;?\u{1b}\\", false),
        ("\u{1b}[>q", false),
    ])
    func realAnswers(_ query: String, _ sent: Bool) {
        let shell = Shell()
        let terminal = Terminal(delegate: shell, options: TerminalOptions(featureReport: nil))
        terminal.feed(text: query)
        let (allowed, _) = TerminalResponseFilter.filter(shell.received)
        if sent {
            #expect(
                !shell.received.isEmpty && allowed == shell.received,
                "\(query.debugDescription): \(String(decoding: shell.received, as: UTF8.self).debugDescription)")
        } else {
            #expect(
                allowed.isEmpty,
                "\(query.debugDescription): \(String(decoding: shell.received, as: UTF8.self).debugDescription)")
        }
    }

    /// The in-band resize report, from SwiftTerm, keeps its characters only.
    @Test func inBandResize() {
        let shell = Shell()
        let terminal = Terminal(delegate: shell, options: TerminalOptions(cols: 80, rows: 24, featureReport: nil))
        terminal.feed(text: "\u{1b}[?2048h")
        shell.received = []
        terminal.resize(cols: 100, rows: 30)
        let (allowed, _) = TerminalResponseFilter.filter(shell.received)
        #expect(String(decoding: allowed, as: UTF8.self) == "\u{1b}[48;30;100;0;0t")
    }

    // MARK: The paste (D1)

    /// SwiftTerm's own paste, as `TerminalView.pasteText` runs it: an
    /// unsafe paste is retried with `allowUnsafe`, and still cleaned.
    static func paste(_ text: String, bracketed: Bool) -> String {
        let shell = Shell()
        let terminal = Terminal(delegate: shell, options: TerminalOptions(featureReport: nil))
        if bracketed { terminal.feed(text: "\u{1b}[?2004h") }
        if terminal.paste(TerminalPasteRequest(text: text)) == .rejected {
            terminal.paste(TerminalPasteRequest(text: text), allowUnsafe: true)
        }
        return String(decoding: shell.received, as: UTF8.self)
    }

    @Test func pasteOneLine() {
        #expect(Self.paste("echo hi", bracketed: true) == "\u{1b}[200~echo hi\u{1b}[201~")
        #expect(Self.paste("echo hi", bracketed: false) == "echo hi")
    }

    @Test func pasteLines() {
        #expect(Self.paste("a\nb\n", bracketed: true) == "\u{1b}[200~a\nb\n\u{1b}[201~")
        // Without bracketed paste each line is sent as Return.
        #expect(Self.paste("a\nb\n", bracketed: false) == "a\rb\r")
    }

    /// A pasted "end of paste" marker cannot end the paste: its ESC becomes a space.
    @Test func pasteCannotBreakOut() {
        let sent = Self.paste("safe\u{1b}[201~; rm -rf ~\n", bracketed: true)
        #expect(sent == "\u{1b}[200~safe [201~; rm -rf ~\n\u{1b}[201~")
        #expect(sent.components(separatedBy: "\u{1b}[201~").count == 2, "one end marker, the real one")
        // The tty's own controls (Ctrl-C, Ctrl-U, …) and DEL become spaces too.
        #expect(Self.paste("a\u{03}b\u{15}c\u{7f}", bracketed: false) == "a b c ")
    }

    // MARK: The paste reaches the shell (D1), through the view's gate

    /// What the app's view does with what SwiftTerm sends (`GuardedTerminalView.send`):
    /// everything goes through one `TerminalSendGate`.
    final class GatedShell: TerminalDelegate {
        let gate = TerminalSendGate()
        var received: [UInt8] = []
        var pastingWhenSent: [Bool] = []
        func send(source: Terminal, data: ArraySlice<UInt8>) {
            pastingWhenSent.append(gate.isPasting)
            received += gate.route(Array(data), onMainThread: Thread.isMainThread).allowed
        }
        func showCursor(source: Terminal) {}
        func hideCursor(source: Terminal) {}
        func setTerminalTitle(source: Terminal, title: String) {}
        func setTerminalIconTitle(source: Terminal, title: String) {}
        func windowCommand(source: Terminal, command: Terminal.WindowManipulationCommand) -> [UInt8]? { nil }
        func sizeChanged(source: Terminal) {}
        func bufferActivated(source: Terminal) {}
        func cellSizeInPixels(source: Terminal) -> (width: Int, height: Int)? { (9, 18) }
    }

    /// `TerminalView.pasteText` as the view runs it: inside the gate, with
    /// SwiftTerm's retry of a rejected paste.
    @MainActor static func gatedPaste(_ shell: GatedShell, _ terminal: Terminal, _ text: String) {
        shell.gate.paste {
            if terminal.paste(TerminalPasteRequest(text: text)) == .rejected {
                terminal.paste(TerminalPasteRequest(text: text), allowUnsafe: true)
            }
        }
    }

    /// The paste's own bytes reach the shell; without the gate's mark the
    /// response filter would drop them (it allows answers, not text).
    @MainActor @Test func pastePassesTheGate() {
        let shell = GatedShell()
        let terminal = Terminal(delegate: shell, options: TerminalOptions(featureReport: nil))
        terminal.feed(text: "\u{1b}[?2004h")
        shell.received = []
        Self.gatedPaste(shell, terminal, "echo pasted")
        #expect(String(decoding: shell.received, as: UTF8.self) == "\u{1b}[200~echo pasted\u{1b}[201~")
        #expect(TerminalResponseFilter.filter(Self.b("echo pasted")).allowed.isEmpty, "text alone is not an answer")
        #expect(shell.pastingWhenSent.last == true)
        #expect(!shell.gate.isPasting)
    }

    /// An answer to output is filtered, before and after a paste.
    @MainActor @Test func answersOutsideThePasteAreFiltered() {
        let shell = GatedShell()
        let terminal = Terminal(delegate: shell, options: TerminalOptions(featureReport: nil))
        terminal.feed(text: "\u{1b}[?996n\u{1b}[14t")
        #expect(shell.received.isEmpty, "light/dark and pixel size dropped")
        Self.gatedPaste(shell, terminal, "x")
        shell.received = []
        terminal.feed(text: "\u{1b}[?996n\u{1b}[6n")
        #expect(String(decoding: shell.received, as: UTF8.self).hasPrefix("\u{1b}["))
        #expect(!String(decoding: shell.received, as: UTF8.self).contains("997"), "still filtered after the paste")
    }

    /// The mark is cleared after a paste SwiftTerm rejected and sent again
    /// (a newline without bracketed paste), and a paste off the main thread
    /// would not be trusted.
    @MainActor @Test func gateIsClearAfterARetriedPaste() {
        let shell = GatedShell()
        let terminal = Terminal(delegate: shell, options: TerminalOptions(featureReport: nil))
        #expect(terminal.paste(TerminalPasteRequest(text: "a\nb")) == .rejected, "the case is a retried paste")
        Self.gatedPaste(shell, terminal, "a\nb")
        #expect(String(decoding: shell.received, as: UTF8.self) == "a\rb")
        #expect(!shell.gate.isPasting)
        terminal.feed(text: "\u{1b}[?996n")
        #expect(String(decoding: shell.received, as: UTF8.self) == "a\rb", "an answer after it is filtered")
        // Inside the paste, bytes sent from another thread are filtered.
        var offMain: [UInt8] = [0]
        shell.gate.paste {
            offMain = shell.gate.route(Self.b("echo x"), onMainThread: false).allowed
        }
        #expect(offMain.isEmpty)
    }
}
