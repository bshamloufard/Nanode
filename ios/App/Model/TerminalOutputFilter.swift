import Foundation

/// Drops the image sequences from a terminal's output before the emulator
/// sees them, so nothing the machine prints is decoded as an image:
///
/// - every `OSC 1337` (iTerm2: inline images and files), 7-bit `ESC ] 1337`
///   or 8-bit `0x9D 1337`, up to BEL, `ESC \` or `0x9C`;
/// - every sixel DCS: `ESC P` (or `0x90`), parameters made of digits and
///   `;` only, final `q`, up to `ESC \` or `0x9C`.
///
/// Everything else passes byte for byte: other OSC numbers (`OSC 133`,
/// `OSC 13`, `OSC 1`), other DCS (`DCS + q` XTGETTCAP, `DCS $ q`
/// DECRQSS), and UTF-8 split across chunks. A raw `0x90` or `0x9D` counts
/// as an introducer only where a UTF-8 continuation byte is not expected,
/// as the emulator's own parser reads it.
///
/// State carries across chunks. Memory is bounded: only a sequence's
/// introducer and number or parameters are held (at most `maxHeld`
/// bytes) until it is known; a sequence being dropped holds nothing.
nonisolated struct TerminalOutputFilter: Sendable {
    static let maxHeld = 32

    private enum State: Sendable, Equatable {
        case ground
        /// `ESC` seen in ground.
        case escape
        /// An OSC introducer and its number so far (held, not yet passed).
        case oscNumber
        /// A DCS introducer and its parameters so far (held).
        case dcsParams
        /// Dropping a sequence until its string terminator; `afterEscape`
        /// when the last byte was ESC (a `\` then ends it).
        case dropping(afterEscape: Bool)
    }

    private var state: State = .ground
    private var held: [UInt8] = []
    /// UTF-8 continuation bytes still expected in ground.
    private var continuation = 0
    /// Digits of the OSC number so far.
    private var oscDigits: [UInt8] = []
    /// The DCS parameters held are only digits and `;`.
    private var dcsPlainParams = true

    init() {}

    /// The bytes to give the emulator for this chunk.
    mutating func filter(_ input: some Sequence<UInt8>) -> [UInt8] {
        var out: [UInt8] = []
        for byte in input { step(byte, into: &out) }
        return out
    }

    private mutating func step(_ b: UInt8, into out: inout [UInt8]) {
        switch state {
        case .ground:
            if continuation > 0 {
                if b >= 0x80 && b <= 0xBF {
                    continuation -= 1
                    out.append(b)
                    return
                }
                continuation = 0
            }
            switch b {
            case 0x1B:
                state = .escape
                held = [b]
            case 0x9D:
                startOSC([b])
            case 0x90:
                startDCS([b])
            default:
                if b >= 0xC2 && b <= 0xDF { continuation = 1 }
                else if b >= 0xE0 && b <= 0xEF { continuation = 2 }
                else if b >= 0xF0 && b <= 0xF4 { continuation = 3 }
                out.append(b)
            }

        case .escape:
            switch b {
            case 0x5D: startOSC(held + [b]) // ]
            case 0x50: startDCS(held + [b]) // P
            default:
                // Not ours: the ESC and this byte go on. A second ESC starts over.
                out.append(contentsOf: held)
                held = []
                state = .ground
                step(b, into: &out)
            }

        case .oscNumber:
            if b >= 0x30 && b <= 0x39 && oscDigits.count < 8 {
                oscDigits.append(b)
                held.append(b)
                return
            }
            if oscDigits == Array("1337".utf8) && (b == 0x3B || b == 0x07 || b == 0x1B || b == 0x9C) {
                // An iTerm2 sequence: drop it, the terminator included.
                held = []
                if b == 0x07 || b == 0x9C { state = .ground }
                else if b == 0x1B { state = .dropping(afterEscape: true) }
                else { state = .dropping(afterEscape: false) }
                return
            }
            // Another OSC: what was held goes on, and the rest passes as is.
            out.append(contentsOf: held)
            held = []
            state = .ground
            step(b, into: &out)

        case .dcsParams:
            if b >= 0x30 && b <= 0x3F { // parameters
                if !((b >= 0x30 && b <= 0x39) || b == 0x3B) { dcsPlainParams = false }
                hold(b)
                return
            }
            if b >= 0x20 && b <= 0x2F { // an intermediate: not a sixel
                dcsPlainParams = false
                hold(b)
                return
            }
            if b == 0x71 && dcsPlainParams { // q: sixel
                held = []
                state = .dropping(afterEscape: false)
                return
            }
            out.append(contentsOf: held)
            held = []
            state = .ground
            step(b, into: &out)

        case .dropping(let afterEscape):
            if b == 0x9C || b == 0x07 && !afterEscape && isDroppingOSC {
                state = .ground
            } else if afterEscape && b == 0x5C {
                state = .ground
            } else {
                state = .dropping(afterEscape: b == 0x1B)
            }
        }
    }

    /// Which kind is being dropped only matters for BEL (OSC ends with BEL,
    /// DCS does not); kept as a flag set when dropping starts.
    private var isDroppingOSC: Bool { droppingOSC }
    private var droppingOSC = false

    private mutating func startOSC(_ prefix: [UInt8]) {
        held = prefix
        oscDigits = []
        droppingOSC = true
        state = .oscNumber
    }

    private mutating func startDCS(_ prefix: [UInt8]) {
        held = prefix
        dcsPlainParams = true
        droppingOSC = false
        state = .dcsParams
    }

    /// Holds a DCS parameter byte. Past the bound, the sequence is treated
    /// as a sixel (dropped) rather than held without limit.
    private mutating func hold(_ b: UInt8) {
        if held.count >= Self.maxHeld {
            held = []
            state = .dropping(afterEscape: false)
            return
        }
        held.append(b)
    }
}
