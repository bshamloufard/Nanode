import Foundation
import Synchronization

/// The emulator's own answers to what the machine printed (handoff
/// section 6, "What the emulator must not honour"; section 8, item 7).
///
/// Every answer is typed into the shell as if the user had typed it, where
/// the agent reads it. So an answer goes out only when it describes the
/// terminal itself and is on this list; anything else is dropped:
///
/// - allowed: the cursor's position (CPR, DECXCPR), device attributes
///   (DA1, DA2, DA3), the status reports SwiftTerm gives as constants
///   (`0n`, `?10n`, `?21n`, …), the text area's size in characters
///   (`CSI 8/9 ; … t`), the in-band resize report (`CSI 48 ; rows ; cols ;
///   … t`, its pixel sizes rewritten to 0), mode reports (DECRPM), the
///   kitty keyboard flags, DECRQSS and XTGETTCAP replies (terminal state
///   and terminfo), mouse reports (the user's own taps), focus reports
///   (SwiftTerm sends them only after the program turned mode 1004 on, and
///   they say only whether the terminal has the keyboard), and the cursor
///   keys a tap on an OSC 133 prompt sends to move the cursor there
///   (`CSI A`–`D`, `SS3 A`–`D`, `CSI 1 u`, `CSI 1 ; 1 u`);
/// - dropped: every OSC answer (window title and icon reports, colour
///   reports, clipboard reads, iTerm2 and kitty clipboard replies), the
///   light or dark preference (`CSI ? 997 ; … n`) and whether the terminal
///   is on screen (`CSI ? 999 ; … n`), every size in pixels (`CSI 4 / 5 /
///   6 ; … t`: they describe the device), the window's state and position,
///   APC answers (kitty graphics) and anything not recognised.
nonisolated enum TerminalResponseFilter {
    enum Verdict: Equatable {
        case allow(String)
        case drop(String)
        /// Sent, rewritten: the bytes that go instead.
        case rewrite(String, [UInt8])
    }

    /// The allowed part of `bytes`, and what was decided for each sequence.
    static func filter(_ bytes: [UInt8]) -> (allowed: [UInt8], verdicts: [Verdict]) {
        var allowed: [UInt8] = []
        var verdicts: [Verdict] = []
        var i = 0
        while i < bytes.count {
            let (length, verdict) = sequence(bytes, from: i)
            switch verdict {
            case .allow: allowed.append(contentsOf: bytes[i..<(i + length)])
            case .rewrite(_, let replacement): allowed.append(contentsOf: replacement)
            case .drop: break
            }
            verdicts.append(verdict)
            i += max(1, length)
        }
        return (allowed, verdicts)
    }

    /// One sequence at `start`: its length and the verdict.
    private static func sequence(_ b: [UInt8], from start: Int) -> (Int, Verdict) {
        let esc: UInt8 = 0x1b
        var i = start
        let introducer: UInt8
        if b[i] == esc, i + 1 < b.count {
            introducer = b[i + 1]
            i += 2
        } else if b[i] >= 0x80 && b[i] <= 0x9f {
            // An 8-bit C1 control (after S8C1T): CSI 0x9b, DCS 0x90, OSC 0x9d, APC 0x9f.
            introducer = b[i] - 0x40
            i += 1
        } else {
            // Plain bytes are never an answer the emulator should give.
            return (1, .drop("plain"))
        }
        switch introducer {
        case 0x5b:  // CSI
            var params: [UInt8] = []
            while i < b.count, b[i] >= 0x20, b[i] <= 0x3f {
                params.append(b[i])
                i += 1
            }
            guard i < b.count else { return (i - start, .drop("CSI cut")) }
            let final = b[i]
            i += 1
            // X10 mouse: `CSI M` and three raw bytes.
            if final == 0x4d && params.isEmpty { i = min(b.count, i + 3) }
            return (i - start, csi(params: params, final: final))
        case 0x50:  // DCS
            let end = stringEnd(b, from: i)
            let body = Array(b[i..<min(end.bodyEnd, b.count)])
            let verdict: Verdict
            if body.starts(with: Array("1$r".utf8)) || body.starts(with: Array("0$r".utf8)) {
                verdict = .allow("DECRQSS")
            } else if body.starts(with: Array("1+r".utf8)) || body.starts(with: Array("0+r".utf8)) {
                verdict = .allow("XTGETTCAP")
            } else if body.starts(with: Array("!|".utf8)) {
                verdict = .allow("DA3")
            } else {
                verdict = .drop("DCS")
            }
            return (end.next - start, verdict)
        case 0x5d:  // OSC: titles, colours, clipboard, iTerm2, kitty clipboard
            return (stringEnd(b, from: i).next - start, .drop("OSC"))
        case 0x5f, 0x5e, 0x58:  // APC, PM, SOS
            return (stringEnd(b, from: i).next - start, .drop("APC"))
        case 0x4f:  // SS3: the application-mode cursor keys of a tap on a prompt
            guard i < b.count else { return (i - start, .drop("SS3 cut")) }
            let key = b[i]
            return (i + 1 - start, (0x41...0x44).contains(key) ? .allow("cursor key") : .drop("SS3"))
        default:
            return (i - start, .drop("ESC"))
        }
    }

    private static func csi(params: [UInt8], final: UInt8) -> Verdict {
        let text = String(decoding: params, as: UTF8.self)
        let numbers = text.trimmingCharacters(in: CharacterSet(charactersIn: "?><=$ "))
            .split(separator: ";", omittingEmptySubsequences: false).map { Int($0) ?? -1 }
        let first = numbers.first ?? -1
        switch final {
        case 0x52: return .allow("CPR")  // R
        case 0x63: return .allow("DA")  // c
        case 0x6e:  // n
            // The light or dark preference (?997) and whether the terminal is on screen (?999).
            if text.hasPrefix("?"), (996...999).contains(first) { return .drop("DSR \(first)") }
            return .allow("DSR")
        case 0x74 where !text.hasPrefix("?"):  // t
            switch first {
            case 8, 9: return .allow("size in characters")
            case 48 where numbers.count == 5 && numbers.allSatisfy({ $0 >= 0 }):
                // The in-band resize report: the characters stay, the pixels go.
                return .rewrite("in-band size", Array("\u{1b}[48;\(numbers[1]);\(numbers[2]);0;0t".utf8))
            default: return .drop("window report \(first)")
            }
        case 0x79 where text.hasSuffix("$"): return .allow("DECRPM")  // $y
        case 0x75 where text.hasPrefix("?"): return .allow("kitty keyboard")  // ?u
        case 0x75 where text == "1" || text == "1;1": return .allow("cursor key")  // u: a tap on a prompt
        case 0x41...0x44 where params.isEmpty: return .allow("cursor key")  // A–D: a tap on a prompt
        case 0x4d, 0x6d: return .allow("mouse")  // M (SGR), m
        case 0x49 where params.isEmpty, 0x4f where params.isEmpty: return .allow("focus")  // I, O
        default: return .drop("CSI \(Character(Unicode.Scalar(final)))")
        }
    }

    /// Where a string sequence's body ends (BEL, ST `ESC \`, or 8-bit ST)
    /// and where the next sequence starts.
    private static func stringEnd(_ b: [UInt8], from start: Int) -> (bodyEnd: Int, next: Int) {
        var i = start
        while i < b.count {
            if b[i] == 0x07 || b[i] == 0x9c { return (i, i + 1) }
            if b[i] == 0x1b, i + 1 < b.count, b[i + 1] == 0x5c { return (i, i + 2) }
            i += 1
        }
        return (b.count, b.count)
    }
}

/// Which of the emulator's outgoing bytes are a paste (sent as they are)
/// and which are answers (through `TerminalResponseFilter`), for the
/// review's D1. SwiftTerm sends both by the same delegate call; the paste
/// is the one sent synchronously, on the main thread, from inside the
/// view's own paste call. `paste(_:)` marks that span; an answer is
/// produced while output is parsed, never inside it.
nonisolated final class TerminalSendGate: Sendable {
    private let pasting = Mutex(false)

    init() {}

    /// Whether a paste is being sent now.
    var isPasting: Bool { pasting.withLock { $0 } }

    /// Runs `send` (SwiftTerm's paste, with its own cleaning and its retry
    /// of a rejected paste) as the paste; the mark is cleared after, however
    /// `send` returns.
    func paste(_ send: () -> Void) {
        pasting.withLock { $0 = true }
        defer { pasting.withLock { $0 = false } }
        send()
    }

    /// What goes to the shell of `data` the emulator sends: all of it when
    /// it is the paste (sent on the main thread while `paste` runs),
    /// otherwise the allowed answers.
    func route(_ data: [UInt8], onMainThread: Bool) -> (allowed: [UInt8], verdicts: [TerminalResponseFilter.Verdict]) {
        if onMainThread && isPasting { return (data, []) }
        return TerminalResponseFilter.filter(data)
    }
}
