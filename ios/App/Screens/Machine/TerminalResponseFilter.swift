import Foundation

/// The emulator's own answers to what the machine printed (handoff
/// section 6, "What the emulator must not honour"; section 8, item 7).
///
/// Every answer is typed into the shell as if the user had typed it, where
/// the agent reads it. So an answer goes out only when it describes the
/// terminal itself and is on this list; anything else is dropped:
///
/// - allowed: the cursor's position (CPR, DECXCPR), device attributes
///   (DA1, DA2, DA3), the status report (DSR), the text area's and the
///   cell's size (`CSI 4/6/8/9 ; … t`), mode reports (DECRPM), the kitty
///   keyboard flags, DECRQSS and XTGETTCAP replies (terminal state and
///   terminfo), and mouse and focus reports (the user's own taps);
/// - dropped: every OSC answer (window title and icon reports, colour
///   reports, clipboard reads, iTerm2 and kitty clipboard replies), the
///   screen's size in pixels (`CSI 5 ; … t`, it describes the device), APC
///   answers (kitty graphics) and anything not recognised.
nonisolated enum TerminalResponseFilter {
    enum Verdict: Equatable {
        case allow(String)
        case drop(String)
    }

    /// The allowed part of `bytes`, and what was decided for each sequence.
    static func filter(_ bytes: [UInt8]) -> (allowed: [UInt8], verdicts: [Verdict]) {
        var allowed: [UInt8] = []
        var verdicts: [Verdict] = []
        var i = 0
        while i < bytes.count {
            let (length, verdict) = sequence(bytes, from: i)
            if case .allow = verdict { allowed.append(contentsOf: bytes[i..<(i + length)]) }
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
        case 0x5b: // CSI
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
        case 0x50: // DCS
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
        case 0x5d: // OSC: titles, colours, clipboard, iTerm2, kitty clipboard
            return (stringEnd(b, from: i).next - start, .drop("OSC"))
        case 0x5f, 0x5e, 0x58: // APC, PM, SOS
            return (stringEnd(b, from: i).next - start, .drop("APC"))
        default:
            return (i - start, .drop("ESC"))
        }
    }

    private static func csi(params: [UInt8], final: UInt8) -> Verdict {
        let text = String(decoding: params, as: UTF8.self)
        let numbers = text.trimmingCharacters(in: CharacterSet(charactersIn: "?><=$ "))
            .split(separator: ";").map { Int($0) ?? -1 }
        switch final {
        case 0x52: return .allow("CPR") // R
        case 0x63: return .allow("DA") // c
        case 0x6e: return .allow("DSR") // n
        case 0x74: // t: sizes in characters, and the text area's and the cell's in pixels
            if let first = numbers.first, [4, 6, 8, 9].contains(first) { return .allow("size") }
            return .drop("window report")
        case 0x79 where text.hasSuffix("$"): return .allow("DECRPM") // $y
        case 0x75 where text.hasPrefix("?"): return .allow("kitty keyboard") // ?u
        case 0x4d, 0x6d: return .allow("mouse") // M (SGR), m
        case 0x49 where params.isEmpty, 0x4f where params.isEmpty: return .allow("focus") // I, O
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
