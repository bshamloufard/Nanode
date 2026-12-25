import Foundation
import SwiftTerm
import Testing

/// D3: no image sequence the machine prints reaches the emulator.
@Suite("Terminal output filter")
nonisolated struct TerminalOutputFilterTests {
    static let esc: UInt8 = 0x1B
    static let sub: UInt8 = 0x1A
    static func b(_ s: String) -> [UInt8] { Array(s.utf8) }

    /// iTerm2's inline image: `OSC 1337 ; File=inline=1:<base64> BEL`.
    static let iterm = b("\u{1b}]1337;File=inline=1;size=8:iVBORw0KGgo=")
    /// A sixel image: `DCS q <data>` (ST added per case).
    static let sixel = b("\u{1b}Pq#0;2;100;0;0#0~~~~~~-~~~~~~")

    static func run(_ chunks: [[UInt8]]) -> [UInt8] {
        var filter = TerminalOutputFilter()
        return chunks.flatMap { filter.filter($0) }
    }

    // MARK: Dropped, and the same at every split

    struct Dropped: CustomTestStringConvertible, Sendable {
        let name: String
        let input: [UInt8]
        let output: [UInt8]
        var testDescription: String { name }
    }

    static let dropped: [Dropped] = [
        Dropped(
            name: "iTerm2 image, BEL", input: b("ab") + iterm + [0x07] + b("cd"),
            output: b("ab") + [esc, sub] + b("cd")),
        Dropped(
            name: "iTerm2 image, ESC \\", input: b("ab") + iterm + [esc, 0x5C] + b("cd"),
            output: b("ab") + [esc, sub] + b("cd")),
        Dropped(
            name: "iTerm2 image, 8-bit ST", input: b("ab") + iterm + [0x9C] + b("cd"),
            output: b("ab") + [esc, sub] + b("cd")),
        Dropped(
            name: "iTerm2 image, 8-bit OSC after ESC [",
            input: b("\u{1b}[1") + [0x9D] + b("1337;File=x:AA") + [0x9C] + b("ok"),
            output: b("\u{1b}[1") + [sub] + b("ok")),
        Dropped(
            name: "OSC 01337 (leading zero)", input: b("\u{1b}]01337;File=x:AA\u{07}ok"),
            output: [esc, sub] + b("ok")),
        Dropped(
            name: "OSC 13<SOH>37 (an ignored control inside the number)",
            input: b("\u{1b}]13\u{01}37;File=x:AA\u{07}ok"),
            output: [esc, sub] + b("ok")),
        Dropped(name: "OSC 1337 with no payload", input: b("\u{1b}]1337\u{07}ok"), output: [esc, sub] + b("ok")),
        Dropped(
            name: "OSC with 100 leading zeros",
            input: b("\u{1b}]") + Array(repeating: 0x30, count: 100) + b("1337;x\u{07}ok"),
            output: [esc, sub] + b("ok")),
        Dropped(
            name: "sixel, ESC \\", input: b("ab") + sixel + [esc, 0x5C] + b("cd"),
            output: b("ab") + [esc, sub] + b("cd")),
        Dropped(
            name: "sixel, 8-bit ST", input: b("ab") + sixel + [0x9C] + b("cd"), output: b("ab") + [esc, sub] + b("cd")),
        Dropped(name: "sixel with parameters", input: b("\u{1b}P0;1;8q#0~~\u{1b}\\ok"), output: [esc, sub] + b("ok")),
        Dropped(
            name: "sixel, 8-bit DCS after ESC", input: [esc, 0x90] + b("q#0~~") + [0x9C] + b("ok"),
            output: [esc, sub] + b("ok")),
        // An 8-bit DCS inside the header starts it again: what was collected is gone.
        Dropped(
            name: "sixel, ESC P $ 0x90 q", input: b("\u{1b}P$") + [0x90] + b("q#0~~\u{1b}\\ok"),
            output: [esc, sub] + b("ok")),
        Dropped(
            name: "sixel, ESC P ? 0x90 q", input: b("\u{1b}P?") + [0x90] + b("q#0~~\u{1b}\\ok"),
            output: [esc, sub] + b("ok")),
        Dropped(
            name: "sixel, ESC P SP 0x90 q", input: b("\u{1b}P ") + [0x90] + b("q#0~~\u{1b}\\ok"),
            output: [esc, sub] + b("ok")),
        Dropped(
            name: "image inside ordinary output",
            input: b("line 1\r\n\u{1b}[31mred\u{1b}[0m ") + iterm + [0x07] + b(" after\r\n"),
            output: b("line 1\r\n\u{1b}[31mred\u{1b}[0m ") + [esc, sub] + b(" after\r\n")),
        Dropped(
            name: "an image ended by the next sequence's ESC", input: iterm + b("\u{1b}[1mbold"),
            output: [esc, sub] + b("\u{1b}[1mbold")),
        Dropped(name: "APC (kitty graphics)", input: b("\u{1b}_Gf=100;AAAA\u{1b}\\ok"), output: [esc, sub] + b("ok")),
    ]

    @Test(arguments: dropped)
    func dropsWhole(_ c: Dropped) {
        #expect(Self.run([c.input]) == c.output)
    }

    @Test(arguments: dropped)
    func dropsAtEverySplit(_ c: Dropped) {
        for k in 0...c.input.count {
            let out = Self.run([Array(c.input[..<k]), Array(c.input[k...])])
            #expect(out == c.output, "split at \(k)")
        }
        #expect(Self.run(c.input.map { [$0] }) == c.output, "one byte at a time")
    }

    // MARK: Passed untouched

    static let passed: [(String, [UInt8])] = [
        ("text and colours", b("hello \u{1b}[1;31mworld\u{1b}[0m\r\n")),
        ("UTF-8", b("héllo ❝quote❞ 日本 🙂\r\n")),
        ("OSC 8 link", b("\u{1b}]8;;https://example.com/a?b=1\u{1b}\\link\u{1b}]8;;\u{1b}\\")),
        ("OSC 6973", b("\u{1b}]6973;turn=3;state=done\u{07}")),
        ("OSC 133 prompt marks", b("\u{1b}]133;A\u{07}$ \u{1b}]133;B\u{07}ls\u{1b}]133;C\u{07}")),
        ("OSC 13", b("\u{1b}]13;x\u{07}")),
        ("OSC 1 icon title", b("\u{1b}]1;title\u{07}")),
        ("OSC 0 title with UTF-8", b("\u{1b}]0;tïtle ❝x❞\u{1b}\\")),
        ("OSC 13370", b("\u{1b}]13370;x\u{07}")),
        ("OSC 133 then 7", b("\u{1b}]133;7\u{07}")),
        ("OSC with no number", b("\u{1b}];1337\u{07}")),
        ("OSC 1337x (not a number)", b("\u{1b}]1337x;y\u{07}")),
        ("DCS + q (XTGETTCAP)", b("\u{1b}P+q544e\u{1b}\\")),
        ("DCS $ q (DECRQSS)", b("\u{1b}P$qm\u{1b}\\")),
        ("DCS ? q (a private marker: not a sixel)", b("\u{1b}P?1q\u{1b}\\")),
        ("DCS tmux passthrough", b("\u{1b}Ptmux;\u{1b}\u{1b}[1m\u{1b}\\")),
        ("8-bit bytes in ground are text", [0xE2, 0x9D, 0x9D, 0x20, 0xC2, 0x90, 0x20, 0xC2, 0x9D]),
        ("CSI with intermediate", b("\u{1b}[2 q\u{1b}[?2004h")),
        ("ESC sequences", b("\u{1b}7\u{1b}8\u{1b}(B\u{1b}=")),
    ]

    @Test(arguments: passed.indices)
    func passesUntouched(_ i: Int) {
        let (name, input) = Self.passed[i]
        #expect(Self.run([input]) == input, "\(name)")
        for k in 0...input.count {
            #expect(Self.run([Array(input[..<k]), Array(input[k...])]) == input, "\(name), split at \(k)")
        }
    }

    // MARK: Bounded

    /// An image never terminated: nothing more reaches the emulator, nothing
    /// is held, and a reset (every attach) starts over.
    @Test func runawayThenReset() {
        var filter = TerminalOutputFilter()
        var out = filter.filter(Self.iterm)
        let chunk = [UInt8](repeating: 0x41, count: 1 << 20)
        for _ in 0..<10 {
            out += filter.filter(chunk)
            #expect(filter.heldCount == 0)
        }
        #expect(out == [Self.esc, Self.sub])
        filter = TerminalOutputFilter()
        #expect(filter.filter(Self.b("hello")) == Self.b("hello"))
    }

    @Test func runawaySixel() {
        var filter = TerminalOutputFilter()
        var total = filter.filter(Self.sixel).count
        let chunk = [UInt8](repeating: 0x7E, count: 1 << 20)
        for _ in 0..<5 { total += filter.filter(chunk).count }
        #expect(total == 2)
        #expect(filter.heldCount == 0)
    }

    /// A long run of parameters or zeros: held at most `maxHeld` bytes, then dropped.
    @Test func heldIsBounded() {
        var filter = TerminalOutputFilter()
        _ = filter.filter(Self.b("\u{1b}P"))
        for _ in 0..<10_000 {
            _ = filter.filter([0x31, 0x3B])
            #expect(filter.heldCount <= TerminalOutputFilter.maxHeld + 1)
        }
        var osc = TerminalOutputFilter()
        _ = osc.filter(Self.b("\u{1b}]"))
        for _ in 0..<10_000 {
            _ = osc.filter([0x30])
            #expect(osc.heldCount <= TerminalOutputFilter.maxHeld + 1)
        }
    }

    /// A passed OSC longer than the limit is cancelled in the emulator.
    @Test func longOSCIsCut() {
        var filter = TerminalOutputFilter()
        let long =
            Self.b("\u{1b}]8;;https://x/") + [UInt8](repeating: 0x61, count: TerminalOutputFilter.maxPassedOSC + 10) + [
                0x07
            ] + Self.b("ok")
        let out = filter.filter(long)
        #expect(out.count < TerminalOutputFilter.maxPassedOSC + 20)
        #expect(out.suffix(3) == [Self.sub, 0x6F, 0x6B])
    }

    // MARK: Against SwiftTerm itself

    /// Counts what would be decoded as an image.
    final class Recorder: TerminalDelegate {
        var iterm = 0
        var sixels = 0
        func send(source: Terminal, data: ArraySlice<UInt8>) {}
        func showCursor(source: Terminal) {}
        func hideCursor(source: Terminal) {}
        func setTerminalTitle(source: Terminal, title: String) {}
        func setTerminalIconTitle(source: Terminal, title: String) {}
        func windowCommand(source: Terminal, command: Terminal.WindowManipulationCommand) -> [UInt8]? { nil }
        func sizeChanged(source: Terminal) {}
        func scrolled(source: Terminal, yDisp: Int) {}
        func linefeed(source: Terminal) {}
        func bufferActivated(source: Terminal) {}
        func createImageFromBitmap(source: Terminal, bytes: inout [UInt8], width: Int, height: Int) { sixels += 1 }
        func createImage(
            source: Terminal, data: TerminalData, width: ImageSizeRequest, height: ImageSizeRequest,
            preserveAspectRatio: Bool
        ) { iterm += 1 }
    }

    /// The app's options (`TerminalSurfaceView`).
    static func terminal(_ recorder: Recorder) -> Terminal {
        let options = TerminalOptions(
            termName: "xterm-256color", scrollback: 100, enableSixelReported: false,
            kittyGraphics: KittyGraphicsConfiguration(storageLimitBytesPerScreen: 0),
            featureReport: nil, maximumOscBytes: 1 << 20, kittyClipboardPolicy: [])
        let terminal = Terminal(delegate: recorder, options: options)
        terminal.registerOscHandler(code: 1337) { _ in recorder.iterm += 1 }
        return terminal
    }

    struct SplitMix: RandomNumberGenerator {
        var state: UInt64
        mutating func next() -> UInt64 {
            state &+= 0x9E37_79B9_7F4A_7C15
            var z = state
            z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
            z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
            return z ^ (z >> 31)
        }
    }

    /// Pieces that start, end, split and disguise sequences, and the
    /// bodies of an iTerm2 image and a sixel.
    static let vocabulary: [[UInt8]] =
        [
            [esc], [0x5D], [0x50], [0x5B], [0x5F], [0x58], [0x20], [0x9D], [0x90], [0x9B], [0x9C], [0x9F], [0x98],
            [0x07], [0x18], [0x1A], [0x19], [0x01], [0x1C], [0x7F], [0x5C],
            b("1337"), b("01337"), b("133"), b("7"), b(";"), b("q"), b("$"), b("+"), b("?"), b(":"), b("1"), b("0"),
            [0xE2], [0xE2, 0x9D], [0x9D, 0x9D], [0xC3], [0xA0], [0xF0, 0x9F], b("é"),
            b("8;;http://x"), b("6973;x"), b("File=inline=1:iVBORw0KGgo="), b("#0;2;100;0;0#0~~~~~~-~~~~~~"),
            b("a"), b("[1m"), [esc, 0x5C],
        ] + (0x80...0x9F).map { [UInt8($0)] }

    /// A DCS header made of random header bytes (intermediates, parameters,
    /// private markers, C0 and every 8-bit C1 control) before a sixel's `q`.
    static func dcsHeader(using rng: inout SplitMix) -> [UInt8] {
        let alphabet: [UInt8] = Array(0x20...0x3F) + Array(0x80...0x9F) + [0x01, 0x18, 0x19, 0x1A, 0x7F]
        var out: [UInt8] = Bool.random(using: &rng) ? [esc, 0x50] : [esc, 0x5B, 0x31, 0x90]
        for _ in 0..<Int.random(in: 0...4, using: &rng) { out.append(alphabet.randomElement(using: &rng)!) }
        out += b("q#0;2;100;0;0#0~~~~")
        out += [[esc, 0x5C], [0x9C], [0x07]].randomElement(using: &rng)!
        return out + b("ok")
    }

    /// Random streams over that vocabulary, cut into random chunks: fed raw
    /// to SwiftTerm many decode an image; filtered, none does.
    @Test func noImageReachesSwiftTerm() {
        var rng = SplitMix(state: 0x6E616E6F6465)
        var rawImages = 0
        var filteredImages = 0
        for _ in 0..<9_000 {
            var stream: [UInt8] = []
            let kind = Int.random(in: 0..<3, using: &rng)
            if kind == 2 {
                stream = Self.dcsHeader(using: &rng)
            } else if kind == 0 {
                // A real image sequence, with pieces put in, before and after.
                stream = Self.dropped.randomElement(using: &rng)!.input
                for _ in 0..<Int.random(in: 0...3, using: &rng) {
                    let at = Int.random(in: 0...stream.count, using: &rng)
                    stream.insert(contentsOf: Self.vocabulary.randomElement(using: &rng)!, at: at)
                }
                for _ in 0..<Int.random(in: 0...3, using: &rng) {
                    stream = Self.vocabulary.randomElement(using: &rng)! + stream
                }
            } else {
                for _ in 0..<Int.random(in: 1...40, using: &rng) {
                    stream += Self.vocabulary.randomElement(using: &rng)!
                }
            }
            // Raw.
            let rawRecorder = Recorder()
            let raw = Self.terminal(rawRecorder)
            raw.feed(byteArray: stream)
            rawImages += rawRecorder.iterm + rawRecorder.sixels
            // Filtered, in random chunks, each fed as it comes.
            let recorder = Recorder()
            let terminal = Self.terminal(recorder)
            var filter = TerminalOutputFilter()
            var i = 0
            while i < stream.count {
                let n = Int.random(in: 1...8, using: &rng)
                let chunk = Array(stream[i..<min(stream.count, i + n)])
                i += n
                let out = filter.filter(chunk)
                if !out.isEmpty { terminal.feed(byteArray: out) }
            }
            filteredImages += recorder.iterm + recorder.sixels
            if recorder.iterm + recorder.sixels > 0 {
                Issue.record("image through: \(stream.map { String(format: "%02X", $0) }.joined(separator: " "))")
                break
            }
        }
        #expect(rawImages > 1_000, "the streams exercise the decoders (raw: \(rawImages))")
        #expect(filteredImages == 0)
    }

    /// The table cases, through SwiftTerm: decoded raw, not filtered.
    @Test(arguments: dropped.filter { !$0.name.hasPrefix("APC") })
    func swiftTermAgrees(_ c: Dropped) {
        let raw = Recorder()
        Self.terminal(raw).feed(byteArray: c.input)
        let filtered = Recorder()
        Self.terminal(filtered).feed(byteArray: Self.run([c.input]))
        #expect(raw.iterm + raw.sixels > 0, "the case is an image to SwiftTerm")
        #expect(filtered.iterm + filtered.sixels == 0)
    }
}
