import Foundation

/// Drops the image sequences from a terminal's output before the emulator
/// sees them, so nothing the machine prints is decoded as an image (the
/// review's D3):
///
/// - every OSC whose number is 1337 (iTerm2: inline images and files),
///   however the emulator would read the number (`01337`, or with ignored
///   control bytes inside it);
/// - every DCS that the emulator hands to its sixel decoder (no
///   intermediate bytes, final `q`);
/// - every APC, SOS and PM (APC is the kitty graphics protocol, which is
///   off; SOS and PM do nothing; dropping them also spares the emulator
///   from buffering up to 65 MiB of APC).
///
/// Everything else passes byte for byte: other OSC numbers (`OSC 8`,
/// `OSC 133`, `OSC 6973`, `OSC 13370`), other DCS (`DCS + q` XTGETTCAP,
/// `DCS $ q` DECRQSS), text and UTF-8 split across chunks.
///
/// **How.** Where a sequence starts depends on the emulator's parser state:
/// SwiftTerm 1.99.3 prints every byte from 0x20 up in its ground state
/// (8-bit `0x9D` and `0x90` included, as UTF-8), but takes `0x9D` as OSC
/// and `0x90` as DCS in every other state. So this is a mirror of that
/// parser (its transition table, ported from `EscapeSequenceParser.swift`
/// at 1.99.3), run over the bytes the emulator is given. A byte that could
/// start a sequence is held (not passed) until the sequence's kind is
/// known; a dropped sequence is replaced by one SUB (0x1A), which returns
/// the emulator to ground from any state, so the mirror and the emulator
/// stay in step. Two places where the emulator's reading depends on how
/// its input happens to be chunked are made unambiguous by dropping the
/// byte: a stray 8-bit control (0x80–0x9F) inside an OSC string, except a
/// UTF-8 continuation within a run of text.
///
/// The mirror must follow the emulator: when SwiftTerm's pin moves, its
/// parser table is compared again (the tests in `NanodeAppTests` feed
/// SwiftTerm itself and fail if an image gets through).
///
/// State carries across chunks. Memory is bounded: at most `maxHeld`
/// bytes are held; a sequence being dropped holds nothing.
nonisolated struct TerminalOutputFilter: Sendable {
    /// The most bytes held while a sequence's kind is unknown. Past this
    /// the sequence is dropped.
    static let maxHeld = 64
    /// The longest OSC passed. A longer one is cut short (SUB, which
    /// cancels it in the emulator) and the rest dropped. Must stay below
    /// the emulator's `maximumOscBytes` (1 MiB, `TerminalSurfaceView`):
    /// past that limit SwiftTerm stops taking 0x9C as a terminator, which
    /// this mirror does not follow.
    static let maxPassedOSC = 64 * 1024

    static let sub: UInt8 = 0x1A

    private enum Mode: Sendable, Equatable {
        /// Bytes go to the emulator; `state` is where its parser is.
        case pass
        /// An OSC's introducer and number so far are held.
        case holdOSC
        /// A DCS's introducer and parameters so far are held; `dcsState`
        /// is where the emulator would be after them.
        case holdDCS
        /// A sequence is being dropped. `dcs`: a DCS (ends only at ST or
        /// SUB); otherwise a string (OSC, APC, SOS, PM). `afterEscape`: the
        /// last byte was an ESC, held.
        case dropping(dcs: Bool, afterEscape: Bool)
    }

    private var mode: Mode = .pass
    private var state: ParserState = .ground
    private var held: [UInt8] = []

    // The OSC being held or passed.
    private var oscValue = 0
    private var oscSawDigit = false
    private var oscNumberDone = false
    private var oscLength = 0
    private var oscInRun = false
    private var oscTail: [UInt8] = []

    // The DCS being held.
    private var dcsState: ParserState = .dcsEntry
    private var dcsCollected = false

    init() {}

    /// Bytes held now (for tests: never more than `maxHeld` + 1).
    var heldCount: Int { held.count }

    /// The bytes to give the emulator for this chunk.
    mutating func filter(_ input: some Sequence<UInt8>) -> [UInt8] {
        var out: [UInt8] = []
        out.reserveCapacity(input.underestimatedCount)
        for byte in input { step(byte, into: &out) }
        return out
    }

    // MARK: One byte

    private mutating func step(_ b: UInt8, into out: inout [UInt8]) {
        switch mode {
        case .pass:
            pass(b, into: &out)
        case .holdOSC:
            holdOSC(b, into: &out)
        case .holdDCS:
            holdDCS(b, into: &out)
        case .dropping(let dcs, let afterEscape):
            if afterEscape {
                if b == 0x5C { // ESC \ : the sequence's end
                    mode = .pass
                    state = .ground
                    return
                }
                // The ESC ends the sequence and starts another: the
                // emulator (in ground since the SUB) gets it now.
                mode = .pass
                state = .escape
                out.append(0x1B)
                pass(b, into: &out)
                return
            }
            if b == 0x1B {
                mode = .dropping(dcs: dcs, afterEscape: true)
            } else if b == 0x9C || b == Self.sub || (!dcs && (b == 0x07 || b == 0x18 || b == 0x19)) {
                // ST, SUB; and for a string BEL, CAN and EM as well.
                mode = .pass
                state = .ground
            }
        }
    }

    /// The emulator's parser, with the sequences to drop caught at their start.
    private mutating func pass(_ b: UInt8, into out: inout [UInt8]) {
        switch state {
        case .ground:
            // Ground prints everything from 0x20 up (8-bit controls too)
            // and executes C0; only ESC leaves it.
            if b == 0x1B { state = .escape }
            out.append(b)
        case .oscString:
            passOSC(b, into: &out)
        case .apcString, .sosPmApc:
            // Never entered while passing (dropped at their start).
            out.append(b)
        default:
            let (action, next) = Self.transition(state, b)
            if action == .oscStart && next == .oscString {
                startOSC(b)
            } else if next == .apcString || next == .sosPmApc {
                startDrop(dcs: false, into: &out)
            } else if action == .clear && next == .dcsEntry {
                held = [b]
                dcsState = .dcsEntry
                dcsCollected = false
                mode = .holdDCS
            } else {
                out.append(b)
                state = next
            }
        }
    }

    // MARK: OSC

    private mutating func startOSC(_ introducer: UInt8) {
        held = [introducer]
        oscValue = 0
        oscSawDigit = false
        oscNumberDone = false
        oscLength = 0
        oscInRun = false
        oscTail = []
        mode = .holdOSC
    }

    /// How the emulator reads a byte inside an OSC string.
    private enum StringByte {
        /// Part of the payload.
        case payload
        /// Ignored (a C0 control): not part of the payload; ends a run.
        case ignored
        /// Ends the string; `toEscape` when it was ESC.
        case end(toEscape: Bool)
        /// An 8-bit control whose reading depends on chunking: dropped.
        case stray
    }

    private func classifyOSC(_ b: UInt8) -> StringByte {
        switch b {
        case 0x07, 0x18, 0x19, 0x1A: return .end(toEscape: false)
        case 0x1B: return .end(toEscape: true)
        case 0x00...0x1F: return .ignored
        case 0x9C: return Self.expectsContinuation(oscTail) ? .payload : .end(toEscape: false)
        case 0x80...0x9F: return oscInRun && Self.expectsContinuation(oscTail) ? .payload : .stray
        default: return .payload
        }
    }

    private mutating func notePayload(_ b: UInt8) {
        oscLength += 1
        oscInRun = true
        oscTail.append(b)
        if oscTail.count > 4 { oscTail.removeFirst() }
    }

    private mutating func holdOSC(_ b: UInt8, into out: inout [UInt8]) {
        switch classifyOSC(b) {
        case .stray:
            return
        case .ignored:
            held.append(b)
            oscInRun = false
        case .end(let toEscape):
            if oscNumberIs1337 {
                out.append(Self.sub)
                mode = .pass
                if toEscape {
                    out.append(0x1B)
                    state = .escape
                } else {
                    state = .ground
                }
                held = []
                return
            }
            flushOSC(into: &out)
            passOSC(b, into: &out)
            return
        case .payload:
            held.append(b)
            notePayload(b)
            if b >= 0x30 && b <= 0x39 && !oscNumberDone {
                oscSawDigit = true
                oscValue = oscValue * 10 + Int(b - 0x30)
                if oscValue > 1337 { flushOSC(into: &out); return }
            } else if b == 0x3B && !oscNumberDone {
                if oscNumberIs1337 {
                    held = []
                    startDrop(dcs: false, into: &out)
                    return
                }
                flushOSC(into: &out)
                return
            } else {
                // Not a number: the emulator dispatches nothing.
                flushOSC(into: &out)
                return
            }
        }
        if held.count > Self.maxHeld {
            held = []
            startDrop(dcs: false, into: &out)
        }
    }

    /// The number is all digits so far and reads 1337.
    private var oscNumberIs1337: Bool {
        oscSawDigit && oscValue == 1337 && !oscNumberDone
    }

    private mutating func flushOSC(into out: inout [UInt8]) {
        out.append(contentsOf: held)
        held = []
        oscNumberDone = true
        mode = .pass
        state = .oscString
    }

    private mutating func passOSC(_ b: UInt8, into out: inout [UInt8]) {
        switch classifyOSC(b) {
        case .stray:
            return
        case .ignored:
            out.append(b)
            oscInRun = false
        case .end(let toEscape):
            out.append(b)
            state = toEscape ? .escape : .ground
        case .payload:
            if oscLength >= Self.maxPassedOSC {
                startDrop(dcs: false, into: &out)
                return
            }
            out.append(b)
            notePayload(b)
        }
    }

    // MARK: DCS

    private mutating func holdDCS(_ b: UInt8, into out: inout [UInt8]) {
        let (action, next) = Self.transition(dcsState, b)
        switch next {
        case .dcsEntry, .dcsParam, .dcsIntermediate:
            // The emulator's `clear` empties what it collected: an 8-bit
            // DCS (0x90) inside the header starts the header again, and
            // `ESC P $ 0x90 q` is a sixel. In SwiftTerm's table it is the
            // only `clear` that stays in a DCS header (ESC and 0x9B leave
            // it; they take the default branch below).
            if action == .clear { dcsCollected = false }
            if action == .collect { dcsCollected = true }
            held.append(b)
            dcsState = next
            if held.count > Self.maxHeld {
                held = []
                startDrop(dcs: true, into: &out)
            }
        case .dcsPassthrough where action == .dcsHook:
            if !dcsCollected && b == 0x71 { // q: the sixel decoder
                held = []
                startDrop(dcs: true, into: &out)
            } else {
                out.append(contentsOf: held)
                out.append(b)
                held = []
                mode = .pass
                state = .dcsPassthrough
            }
        case .dcsIgnore:
            out.append(contentsOf: held)
            out.append(b)
            held = []
            mode = .pass
            state = .dcsIgnore
        default:
            // The DCS ends before it starts: what was held goes on, and
            // this byte is read from where the emulator then is.
            out.append(contentsOf: held)
            held = []
            mode = .pass
            state = dcsState
            pass(b, into: &out)
        }
    }

    // MARK: Dropping

    /// The emulator gets a SUB (back to ground from any state); the rest
    /// of the sequence is dropped.
    private mutating func startDrop(dcs: Bool, into out: inout [UInt8]) {
        out.append(Self.sub)
        state = .ground
        mode = .dropping(dcs: dcs, afterEscape: false)
    }

    // MARK: UTF-8 in a string

    /// SwiftTerm's `stringExpectsUTF8Continuation`: the payload ends in an
    /// incomplete UTF-8 scalar.
    static func expectsContinuation(_ tail: [UInt8]) -> Bool {
        var continuations = 0
        for byte in tail.reversed() {
            if byte >= 0x80 && byte <= 0xBF {
                continuations += 1
                if continuations == 3 { return false }
                continue
            }
            let size: Int
            switch byte {
            case ..<0x80: size = 1
            case ..<0xC2: size = -1
            case ..<0xE0: size = 2
            case ..<0xF0: size = 3
            case ..<0xF5: size = 4
            default: size = -1
            }
            guard size > 1 else { return false }
            return continuations < size - 1
        }
        return false
    }
}

// MARK: The emulator's parser table

nonisolated extension TerminalOutputFilter {
    /// SwiftTerm's `ParserState`.
    enum ParserState: Int, Sendable {
        case ground, escape, escapeIntermediate, csiEntry, csiParam, csiIntermediate, csiIgnore,
             sosPmApc, oscString, apcString, dcsEntry, dcsParam, dcsIgnore, dcsIntermediate,
             dcsPassthrough
    }

    /// The table's actions this mirror needs to tell apart.
    enum Action: Int, Sendable {
        case other, error, oscStart, clear, collect, dcsHook
    }

    /// (action, next state) for `byte` in `state`, as SwiftTerm's table
    /// and its handling of bytes from 0xA0 up decide.
    static func transition(_ state: ParserState, _ byte: UInt8) -> (Action, ParserState) {
        let code = byte < 0xA0 ? Int(byte) : 0xA0
        let entry = table[state.rawValue * 161 + code]
        let action = Action(rawValue: Int(entry >> 8)) ?? .other
        var next = ParserState(rawValue: Int(entry & 0xFF)) ?? .ground
        if byte >= 0xA0 && action == .error {
            // Bytes from 0xA0 up: kept in these states, back to ground in the others.
            switch state {
            case .csiIgnore, .dcsIgnore, .dcsPassthrough, .ground: next = state
            default: next = .ground
            }
        }
        return (action, next)
    }

    /// Ported from SwiftTerm 1.99.3 `EscapeSequenceParser.buildVt500TransitionTable`
    /// (states and next states; actions reduced to the ones above). The
    /// order of the additions is the original's: later ones win.
    private static let table: [UInt16] = {
        var t = [UInt16](repeating: 0, count: 15 * 161)
        func add(_ codes: [Int], _ s: ParserState, _ a: Action, _ n: ParserState) {
            for c in codes { t[s.rawValue * 161 + c] = UInt16(a.rawValue << 8 | n.rawValue) }
        }
        func add(_ code: Int, _ s: ParserState, _ a: Action, _ n: ParserState) { add([code], s, a, n) }
        func r(_ low: Int, _ high: Int) -> [Int] { Array(low..<high) }
        let all: [ParserState] = [.ground, .escape, .escapeIntermediate, .csiEntry, .csiParam, .csiIntermediate,
                                  .csiIgnore, .sosPmApc, .oscString, .apcString, .dcsEntry, .dcsParam,
                                  .dcsIgnore, .dcsIntermediate, .dcsPassthrough]
        for s in all { add(r(0, 0xA1), s, .error, .ground) }
        let printables = r(0x20, 0x7F)
        let executables = r(0x00, 0x19) + r(0x1C, 0x20)
        add(printables, .ground, .other, .ground)
        for s in all {
            add([0x18, 0x1A, 0x99, 0x9A], s, .other, .ground)
            add(r(0x80, 0x90), s, .other, .ground)
            add(r(0x90, 0x98), s, .other, .ground)
            add(0x9C, s, .other, .ground)
            add(0x1B, s, .clear, .escape)
            add(0x9D, s, .oscStart, .oscString)
            add([0x98, 0x9E], s, .other, .sosPmApc)
            add(0x9F, s, .oscStart, .apcString)
            add(0x9B, s, .clear, .csiEntry)
            add(0x90, s, .clear, .dcsEntry)
        }
        add(executables, .ground, .other, .ground)
        add(executables, .escape, .other, .escape)
        add(0x7F, .escape, .other, .escape)
        add(executables, .oscString, .other, .oscString)
        add(executables, .csiEntry, .other, .csiEntry)
        add(0x7F, .csiEntry, .other, .csiEntry)
        add(executables, .csiParam, .other, .csiParam)
        add(0x7F, .csiParam, .other, .csiParam)
        add(executables, .csiIgnore, .other, .csiIgnore)
        add(executables, .csiIntermediate, .other, .csiIntermediate)
        add(0x7F, .csiIntermediate, .other, .csiIntermediate)
        add(executables, .escapeIntermediate, .other, .escapeIntermediate)
        add(0x7F, .escapeIntermediate, .other, .escapeIntermediate)
        // osc
        add(0x5D, .escape, .oscStart, .oscString)
        add(printables, .oscString, .other, .oscString)
        add(0x7F, .oscString, .other, .oscString)
        add([0x1B, 0x18, 0x1A, 0x07], .oscString, .other, .ground)
        add(0x9C, .oscString, .other, .oscString)
        add(r(0x1C, 0x20), .oscString, .other, .oscString)
        // apc
        add(0x5F, .escape, .oscStart, .apcString)
        // sos/pm
        add([0x58, 0x5E], .escape, .other, .sosPmApc)
        add(printables, .sosPmApc, .other, .sosPmApc)
        add(executables, .sosPmApc, .other, .sosPmApc)
        add(0x9C, .sosPmApc, .other, .ground)
        add(0x7F, .sosPmApc, .other, .sosPmApc)
        // csi
        add(0x5B, .escape, .clear, .csiEntry)
        add(r(0x40, 0x7F), .csiEntry, .other, .ground)
        add(r(0x30, 0x3A), .csiEntry, .other, .csiParam)
        add(0x3B, .csiEntry, .other, .csiParam)
        add([0x3C, 0x3D, 0x3E, 0x3F], .csiEntry, .collect, .csiParam)
        add(r(0x30, 0x3A), .csiParam, .other, .csiParam)
        add(0x3B, .csiParam, .other, .csiParam)
        add(r(0x40, 0x7F), .csiParam, .other, .ground)
        add([0x3C, 0x3D, 0x3E, 0x3F], .csiParam, .other, .csiIgnore)
        add(0x3A, .csiParam, .other, .csiParam)
        add(r(0x20, 0x40), .csiIgnore, .other, .csiIgnore)
        add(0x7F, .csiIgnore, .other, .csiIgnore)
        add(r(0x40, 0x7F), .csiIgnore, .other, .ground)
        add(r(0x20, 0x30), .csiEntry, .collect, .csiIntermediate)
        add(r(0x20, 0x30), .csiIntermediate, .collect, .csiIntermediate)
        add(r(0x30, 0x40), .csiIntermediate, .other, .csiIgnore)
        add(r(0x40, 0x7F), .csiIntermediate, .other, .ground)
        add(r(0x20, 0x30), .csiParam, .collect, .csiIntermediate)
        // esc intermediate
        add(r(0x20, 0x30), .escape, .collect, .escapeIntermediate)
        add(r(0x20, 0x30), .escapeIntermediate, .collect, .escapeIntermediate)
        add(r(0x30, 0x7F), .escapeIntermediate, .other, .ground)
        add(r(0x30, 0x50), .escape, .other, .ground)
        add(r(0x51, 0x58), .escape, .other, .ground)
        add([0x59, 0x5A, 0x5C], .escape, .other, .ground)
        add(r(0x60, 0x7F), .escape, .other, .ground)
        // dcs
        add(0x50, .escape, .clear, .dcsEntry)
        add(executables, .dcsEntry, .other, .dcsEntry)
        add(0x7F, .dcsEntry, .other, .dcsEntry)
        add(r(0x1C, 0x20), .dcsEntry, .other, .dcsEntry)
        add(r(0x20, 0x30), .dcsEntry, .collect, .dcsIntermediate)
        add(0x3A, .dcsEntry, .other, .dcsIgnore)
        add(r(0x30, 0x3A), .dcsEntry, .other, .dcsParam)
        add(0x3B, .dcsEntry, .other, .dcsParam)
        add([0x3C, 0x3D, 0x3E, 0x3F], .dcsEntry, .collect, .dcsParam)
        add(executables, .dcsIgnore, .other, .dcsIgnore)
        add(r(0x20, 0x80), .dcsIgnore, .other, .dcsIgnore)
        add(r(0x1C, 0x20), .dcsIgnore, .other, .dcsIgnore)
        add(executables, .dcsParam, .other, .dcsParam)
        add(0x7F, .dcsParam, .other, .dcsParam)
        add(r(0x1C, 0x20), .dcsParam, .other, .dcsParam)
        add(r(0x30, 0x3A), .dcsParam, .other, .dcsParam)
        add(0x3B, .dcsParam, .other, .dcsParam)
        add([0x3A, 0x3C, 0x3D, 0x3E, 0x3F], .dcsParam, .other, .dcsIgnore)
        add(r(0x20, 0x30), .dcsParam, .collect, .dcsIntermediate)
        add(executables, .dcsIntermediate, .other, .dcsIntermediate)
        add(0x7F, .dcsIntermediate, .other, .dcsIntermediate)
        add(r(0x1C, 0x20), .dcsIntermediate, .other, .dcsIntermediate)
        add(r(0x20, 0x30), .dcsIntermediate, .collect, .dcsIntermediate)
        add(r(0x30, 0x40), .dcsIntermediate, .other, .dcsIgnore)
        add(r(0x40, 0x7F), .dcsIntermediate, .dcsHook, .dcsPassthrough)
        add(r(0x40, 0x7F), .dcsParam, .dcsHook, .dcsPassthrough)
        add(r(0x40, 0x7F), .dcsEntry, .dcsHook, .dcsPassthrough)
        add(executables, .dcsPassthrough, .other, .dcsPassthrough)
        add(printables, .dcsPassthrough, .other, .dcsPassthrough)
        add(0x7F, .dcsPassthrough, .other, .dcsPassthrough)
        add(0x9C, .dcsPassthrough, .other, .ground)
        // The unhook on ESC goes on to the escape state.
        add(0x1B, .dcsPassthrough, .clear, .escape)
        return t
    }()
}
