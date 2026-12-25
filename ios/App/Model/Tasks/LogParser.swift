import Foundation

// MARK: A line being read

/// How text is drawn from here on.
nonisolated struct LogStyle: Sendable, Equatable {
    var color: Int?
    var bold = false
    var dim = false
}

/// One line as read: its text (not yet made safe), cut at
/// `DisplayText.lineLimit` scalars as it arrives so a line of any length
/// costs the same, and the log bytes it accounts for.
nonisolated struct LineDraft: Sendable, Equatable {
    var id: Int?
    var runs: [LogRun] = []
    /// Unicode scalars in `runs`; at most `DisplayText.lineLimit`.
    var scalars = 0
    /// UTF-8 bytes of text past the limit: counted, not kept.
    var overflowBytes = 0
    var bytes = 0

    var plainText: String { runs.map(\.text).joined() }

    mutating func write(_ scalar: Unicode.Scalar, _ style: LogStyle) {
        guard scalars < DisplayText.lineLimit else {
            overflowBytes += UTF8.width(scalar)
            return
        }
        scalars += 1
        if let last = runs.indices.last,
            runs[last].color == style.color, runs[last].bold == style.bold, runs[last].dim == style.dim
        {
            runs[last].text.unicodeScalars.append(scalar)
        } else {
            runs.append(LogRun(text: String(Character(scalar)), color: style.color, bold: style.bold, dim: style.dim))
        }
    }

    /// Backspace: the last character goes. Past the limit the text is not
    /// kept, so there is nothing to remove from what is drawn.
    mutating func erase() {
        guard overflowBytes == 0, let last = runs.indices.last else { return }
        let removed = runs[last].text.removeLast()
        scalars -= removed.unicodeScalars.count
        if runs[last].text.isEmpty { runs.removeLast() }
    }

    mutating func clear() {
        runs = []
        scalars = 0
        overflowBytes = 0
    }

    mutating func appendContent(of other: LineDraft) {
        for run in other.runs {
            let style = LogStyle(color: run.color, bold: run.bold, dim: run.dim)
            for scalar in run.text.unicodeScalars { write(scalar, style) }
        }
        overflowBytes += other.overflowBytes
    }
}

// MARK: The parser

/// Reads terminal output a Unicode scalar at a time into lines. State
/// carries from one read to the next: the style, an escape cut in half, a
/// `\r` not yet acted on. Linear in its input.
nonisolated struct LogParser: Sendable, Equatable {
    /// An escape longer than this is dropped and what follows is text, so
    /// an unterminated one cannot swallow the log. Also how long a read
    /// that starts inside the log waits to be in step.
    static let escapeLimit = 4_096

    private enum State: Sendable, Equatable {
        case ground
        /// After ESC.
        case escape
        /// `ESC` and bytes 0x20–0x2F (a charset select, `ESC ( B`): one final byte ends it.
        case escapeIntermediate
        /// `ESC [`: parameters, then a final byte.
        case csi
        /// OSC, DCS, SOS, PM, APC: dropped up to BEL or ST (`ESC \`).
        case string
        /// ESC inside a string: `\` ends it; anything else starts a new escape.
        case stringEscape
    }

    private var state = State.ground
    private var style = LogStyle()
    /// A `\r` (or a move to column 1) waiting: the next character written replaces the line.
    private var pendingReturn = false
    private var escapeLength = 0
    private var params: [UInt8] = []
    private var csiIntermediate = false
    /// Scalars read while not yet in step; nil once in step.
    private var unsure: Int?

    /// `inStep`: the text starts at the start of the log. Otherwise it may
    /// start inside an escape, and nothing is shown until a point where
    /// every reading agrees.
    init(inStep: Bool) {
        unsure = inStep ? nil : 0
    }

    mutating func feed(_ text: some StringProtocol, line: inout LineDraft, finished: inout [LineDraft]) {
        for scalar in text.unicodeScalars {
            line.bytes += UTF8.width(scalar)
            if let seen = unsure {
                if Self.isInStepAfter(scalar) {
                    unsure = nil
                } else {
                    unsure = seen + 1 < Self.escapeLimit ? seen + 1 : nil
                    continue
                }
            }
            step(scalar, &line, &finished)
        }
    }

    /// From any state these leave the reading in the same place as from
    /// the ground state: a newline and `\r` end every escape (here an
    /// escape never spans a line), ESC starts one, BEL, CAN and SUB end one
    /// or are dropped.
    private static func isInStepAfter(_ scalar: Unicode.Scalar) -> Bool {
        switch scalar.value {
        case 0x0A, 0x0D, 0x1B, 0x07, 0x18, 0x1A: return true
        default: return false
        }
    }

    private mutating func step(_ scalar: Unicode.Scalar, _ line: inout LineDraft, _ finished: inout [LineDraft]) {
        let value = scalar.value
        if state != .ground {
            if value == 0x0A || value == 0x0D {
                state = .ground
            } else {
                escapeLength += 1
                if escapeLength > Self.escapeLimit {
                    state = .ground
                    return
                }
            }
        }
        switch state {
        case .ground:
            ground(scalar, &line, &finished)
        case .escape:
            escape(scalar, &line, &finished)
        case .escapeIntermediate:
            switch value {
            case 0x20...0x2F: break
            case 0x30...0x7E: state = .ground
            default:
                state = .ground
                ground(scalar, &line, &finished)
            }
        case .csi:
            switch value {
            case 0x30...0x3F:
                params.append(UInt8(value))
            case 0x20...0x2F:
                csiIntermediate = true
            case 0x40...0x7E:
                state = .ground
                if !csiIntermediate { finishCSI(UInt8(value)) }
            default:
                // A control or a character: the sequence was broken off.
                state = .ground
                ground(scalar, &line, &finished)
            }
        case .string:
            switch value {
            case 0x07, 0x18, 0x1A: state = .ground
            case 0x1B: state = .stringEscape
            default: break
            }
        case .stringEscape:
            if value == 0x5C {
                state = .ground
            } else {
                state = .escape
                escapeLength = 1
                escape(scalar, &line, &finished)
            }
        }
    }

    private mutating func ground(_ scalar: Unicode.Scalar, _ line: inout LineDraft, _ finished: inout [LineDraft]) {
        switch scalar.value {
        case 0x1B:
            state = .escape
            escapeLength = 1
        case 0x0A:
            pendingReturn = false
            finished.append(line)
            line = LineDraft()
        case 0x0D:
            pendingReturn = true
        case 0x08:
            // After a return the cursor is at the start: nothing to remove.
            if !pendingReturn { line.erase() }
        case 0x09:
            write(scalar, &line)
        case 0x00...0x1F, 0x7F:
            break
        default:
            write(scalar, &line)
        }
    }

    private mutating func write(_ scalar: Unicode.Scalar, _ line: inout LineDraft) {
        if pendingReturn {
            pendingReturn = false
            line.clear()
        }
        line.write(scalar, style)
    }

    private mutating func escape(_ scalar: Unicode.Scalar, _ line: inout LineDraft, _ finished: inout [LineDraft]) {
        switch scalar.value {
        case 0x5B:
            state = .csi
            params.removeAll(keepingCapacity: true)
            csiIntermediate = false
        case 0x5D, 0x50, 0x58, 0x5E, 0x5F:
            state = .string
        case 0x20...0x2F:
            state = .escapeIntermediate
        case 0x30...0x7E:
            state = .ground
        default:
            state = .ground
            ground(scalar, &line, &finished)
        }
    }

    // MARK: CSI

    private mutating func finishCSI(_ final: UInt8) {
        // A private marker (`ESC [ ? 25 h`, `ESC [ > 4 ; 2 m`): not a style.
        if params.contains(where: { $0 >= 0x3C }) { return }
        switch final {
        case 0x6D:  // m
            applySGR(parameters())
        case 0x47:  // G: to column n; column 1 is the start of the line
            let column = parameters()[0][0] ?? 1
            if column <= 1 { pendingReturn = true }
        default:
            break
        }
    }

    /// The parameters split at `;`, each split at `:` (sub-parameters);
    /// an empty one is nil. Never empty.
    private func parameters() -> [[Int?]] {
        var groups: [[Int?]] = [[nil]]
        for byte in params {
            switch byte {
            case 0x3B:
                groups.append([nil])
            case 0x3A:
                groups[groups.count - 1].append(nil)
            default:
                let g = groups.count - 1
                let k = groups[g].count - 1
                groups[g][k] = min((groups[g][k] ?? 0) * 10 + Int(byte - 0x30), 1_000_000)
            }
        }
        return groups
    }

    private mutating func applySGR(_ groups: [[Int?]]) {
        var i = 0
        while i < groups.count {
            let group = groups[i]
            let code = group[0] ?? 0
            i += 1
            if group.count > 1 {
                // The colon form carries its arguments: 38:5:n, 38:2:[space]:r:g:b.
                // Others (48:…, 58:…, 4:3) change nothing drawn here.
                if code == 38 { extendedColor(mode: group[1], index: group.count > 2 ? group[2] : nil) }
                continue
            }
            switch code {
            case 0: style = LogStyle()
            case 1: style.bold = true
            case 2: style.dim = true
            case 22:
                style.bold = false
                style.dim = false
            case 30...37: style.color = code - 30
            case 39: style.color = nil
            case 90...97: style.color = code - 90 + 8
            case 38, 48, 58:
                // The arguments follow as parameters of their own (5;n or
                // 2;r;g;b) and must be consumed, or "48;5;1" would read as bold.
                let mode = i < groups.count ? groups[i][0] : nil
                if code == 38 {
                    extendedColor(mode: mode, index: mode == 5 && i + 1 < groups.count ? groups[i + 1][0] : nil)
                }
                switch mode {
                case 5: i += 2
                case 2: i += 4
                case nil: break
                default: i += 1
                }
            default:
                break
            }
        }
    }

    /// 256 colours: the first sixteen are the terminal colours; the others,
    /// and true colour, are drawn in the default colour (not approximated).
    private mutating func extendedColor(mode: Int?, index: Int?) {
        if mode == 5, let index {
            style.color = (0...15).contains(index) ? index : nil
        } else if mode == 2 {
            style.color = nil
        }
    }
}
