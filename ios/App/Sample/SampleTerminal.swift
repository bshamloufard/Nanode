import Foundation

/// The demo's terminal: canned output, and an echo of what is typed. No
/// network. The canned bytes carry what the emulator must not honour (the
/// shell's OSC 6973 marks, an OSC 52 clipboard read, a title report and a
/// colour query) next to a hyperlink and colours, so the demo shows them
/// handled.
enum SampleTerminal {
    static let state = TerminalPanelState(
        terminals: [
            TerminalTabState(id: TerminalPanelState.agentID, title: "Agent's terminal", isAgent: true),
            TerminalTabState(id: "u1", title: "Terminal 1", isAgent: false),
        ],
        selectedID: TerminalPanelState.agentID, phase: .live, notice: nil, expandRequest: 0)

    static let prompt = "\u{1b}[1;34magent@node22\u{1b}[0m:\u{1b}[1;36m~/api\u{1b}[0m$ "

    static var agentScrollback: Data {
        let esc = "\u{1b}"
        var s = ""
        s += "\(esc)]6973;A\u{07}" + prompt + "npm test -- --runInBand\r\n\(esc)]6973;C\u{07}"
        s += "\r\n> api@2.4.0 test\r\n> jest --runInBand\r\n\r\n"
        s += " \(esc)[42;30m PASS \(esc)[0m test/auth/limiter.test.ts (1.82 s)\r\n"
        s += " \(esc)[42;30m PASS \(esc)[0m test/auth/routes.test.ts\r\n"
        s += " \(esc)[42;30m PASS \(esc)[0m test/billing/invoice.test.ts\r\n\r\n"
        s += "\(esc)[1mTests:\(esc)[0m       \(esc)[32m48 passed\(esc)[0m, 48 total\r\n"
        s += "Time:        6.204 s\r\n"
        // What must get no answer: a clipboard read, a title report, a colour query.
        s += "\(esc)]52;c;?\u{07}\(esc)[21t\(esc)]11;?\u{07}"
        s += "\(esc)]6973;D;0\u{07}"
        s += "Docs: \(esc)]8;;https://nodejs.org/en/blog/release\u{07}Node 22 release notes\(esc)]8;;\u{07}\r\n"
        s += prompt
        return Data(s.utf8)
    }

    static var userScrollback: Data {
        Data(("\u{1b}[1;32mmaya@node22\u{1b}[0m:~/api$ ").utf8)
    }
}

extension DemoAppModel {
    var terminalActions: TerminalActions {
        TerminalActions(
            visible: { [weak self] value in
                guard let self else { return }
                self.terminalShown = value
                if value { self.replayTerminal() }
            },
            select: { [weak self] id in
                guard let self else { return }
                self.terminal.selectedID = id
                self.replayTerminal()
            },
            newTerminal: { [weak self] in
                guard let self else { return }
                let n = self.terminal.terminals.count
                let id = "u\(n)"
                self.terminal.terminals.append(TerminalTabState(id: id, title: "Terminal \(n)", isAgent: false))
                self.terminal.selectedID = id
                self.replayTerminal()
            },
            retry: { [weak self] in self?.replayTerminal() },
            send: { [weak self] data in self?.echo(data) },
            resize: { _, _ in },
            wake: { [weak self] in self?.demoWake() }
        )
    }

    func replayTerminal() {
        guard terminalShown else { return }
        Task {
            // The surface may come a moment after the area.
            for _ in 0..<20 where !terminalPipe.hasSurface { try? await Task.sleep(for: .milliseconds(50)) }
            terminalPipe.reset()
            terminalPipe.feed(terminal.isAgent ? SampleTerminal.agentScrollback : SampleTerminal.userScrollback)
        }
    }

    private func echo(_ data: Data) {
        var out = Data()
        for byte in data {
            switch byte {
            case 0x0d: out.append(contentsOf: Array("\r\n\(terminal.isAgent ? SampleTerminal.prompt : "$ ")".utf8))
            case 0x7f: out.append(contentsOf: [0x08, 0x20, 0x08])
            case 0x20...0x7e: out.append(byte)
            default: break
            }
        }
        terminalPipe.feed(out)
    }
}
