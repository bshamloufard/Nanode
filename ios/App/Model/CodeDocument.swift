import Foundation

// Reading code: a file, a diff, an artifact's text. One reader for all of
// them: a text view that scrolls down, on a page that scrolls sideways when
// lines are unwrapped; line numbers in a gutter that stays put; the code
// coloured by what it is (`CodePalette`), and a diff's rows by what
// changed.
//
// A diff is the one place a surface takes a hue: a run of added or removed
// lines sits on a solid dark tint, because there the tint is the data. The
// code on it stays grey, so it reads as code; the sign before it is the
// mark.

/// What a line says, which picks its colours.
nonisolated enum CodeTone: Sendable, Hashable, CaseIterable {
    case plain
    /// A diff's line that stayed as it was.
    case context
    case added
    case removed
    /// Where a diff's next lines are: "Line 40".
    case hunk
    /// A file's name over what changed in it, or over the file.
    case header
    /// A command, and what it printed.
    case command, output
}

extension CodeTone {
    nonisolated init(_ kind: DiffLineKind) {
        switch kind {
        case .added: self = .added
        case .removed: self = .removed
        case .hunk: self = .hunk
        case .context: self = .context
        }
    }

    /// Its line starts with a diff's sign, or the blank in its place.
    nonisolated var isSigned: Bool {
        switch self {
        case .context, .added, .removed, .command: true
        case .plain, .hunk, .header, .output: false
        }
    }
}

/// A file's name over its code: the name, then more quietly its folder and
/// what became of it. What changed in it stands at the other side.
nonisolated struct CodeHeading: Sendable, Equatable {
    var name: String
    var about: String
    var added = 0
    var removed = 0

    init(path: String, notes: [String] = [], added: Int = 0, removed: Int = 0) {
        name = StepWords.name(path)
        about = ([StepWords.folder(of: path)] + notes).filter { !$0.isEmpty }.joined(separator: " · ")
        (self.added, self.removed) = (added, removed)
    }

    var text: String { about.isEmpty ? name : "\(name) \(about)" }
}

/// A command and the lines it printed.
nonisolated struct CodeRun: Sendable, Equatable {
    var command: String
    var output: String
}

/// A stretch of text in one of the terminal's sixteen colours.
nonisolated struct CodeInk: Sendable, Equatable {
    var location: Int
    var length: Int
    var color: Int
}

// MARK: - The document

/// Code to read, made ready to draw: its text as it is shown, where each
/// line starts, how each line reads and which spans to colour.
nonisolated struct CodeDocument: Sendable {
    /// Lines joined by "\n", each escaped and cut as `DisplayText.line` draws it.
    let text: String
    /// Each line's first UTF-16 offset in `text`.
    let lineStarts: [Int]
    /// Each line's tone; empty when every line is plain.
    let tones: [CodeTone]
    /// Each line's indentation in columns (a tab is four): a wrapped line
    /// continues under its own code, not under the margin.
    let indents: [Int]
    /// Each line's indentation in UTF-16 units: where its code starts.
    let indentLengths: [Int]
    let spans: [SyntaxSpan]
    /// What a command printed in colour, as the terminal's sixteen.
    let inks: [CodeInk]
    /// What is said of a file beside its name, by the line of its name.
    let headings: [Int: CodeHeading]
    /// Number the lines (a file), or not (a diff, which says where it is).
    let numbered: Bool
    /// The first line's number: more than one for a part of a file.
    let firstLine: Int
    /// The first line with a number: a file's name over it has none.
    var firstNumbered: Int { headings[0] == nil ? 0 : 1 }
    /// Where each of a diff's files starts, by its path.
    let fileStarts: [String: Int]
    /// The longest line, in columns: how far an unwrapped page scrolls.
    let widestColumns: Int
    /// Tells two documents apart without comparing their text.
    let id = UUID()

    var lineCount: Int { lineStarts.count }
    /// What the gutter makes room for.
    var lastLine: Int { firstLine + lineCount - 1 - firstNumbered }

    /// A file of any size, made ready off the main thread.
    static func file(_ text: String, language: CodeLanguage?, firstLine: Int = 1, under path: String? = nil) async -> CodeDocument {
        await Task.detached(priority: .userInitiated) {
            CodeDocument(file: text, language: language, firstLine: firstLine, under: path)
        }.value
    }

    /// A diff of any size, made ready off the main thread.
    static func diff(_ diff: DiffState) async -> CodeDocument {
        await Task.detached(priority: .userInitiated) { CodeDocument(diff) }.value
    }

    /// What ran, made ready off the main thread.
    static func commands(_ runs: [CodeRun]) async -> CodeDocument {
        await Task.detached(priority: .userInitiated) { CodeDocument(runs) }.value
    }

    /// A file, or the part of it that starts at `firstLine`: its lines
    /// numbered and coloured as `language` reads, under its name if `path`
    /// is given.
    init(file text: String, language: CodeLanguage?, firstLine: Int = 1, under path: String? = nil) {
        // A final newline ends the last line; it does not start another.
        let body = text.hasSuffix("\n") ? String(text.dropLast()) : text
        var lines = body.split(separator: "\n", omittingEmptySubsequences: false).map { DisplayText.line($0) }
        let shown = lines.joined(separator: "\n")
        var spans = language?.spans(in: shown) ?? []
        var tones: [CodeTone] = [], headings: [Int: CodeHeading] = [:]
        if let path {
            let heading = CodeHeading(path: path)
            for i in spans.indices { spans[i].location += heading.text.utf16.count + 1 }
            lines.insert(heading.text, at: 0)
            (tones, headings) = ([.header], [0: heading])
        }
        self.init(lines: lines, tones: tones, spans: spans, headings: headings, numbered: true, firstLine: firstLine)
    }

    /// A diff: each file under its name, then what changed in it.
    init(_ diff: DiffState) {
        var lines: [(text: String, tone: CodeTone)] = diff.preface.map { ($0, .plain) }
        var headings: [Int: CodeHeading] = [:]
        var fileStarts: [String: Int] = [:]
        for file in diff.files {
            if !lines.isEmpty { lines.append(("", .plain)) }
            let heading = CodeHeading(path: file.change.path, notes: file.notes, added: file.change.added, removed: file.change.removed)
            fileStarts[file.change.path] = lines.count
            headings[lines.count] = heading
            lines.append((heading.text, .header))
            lines += file.lines.map { ($0.text, CodeTone($0.kind)) }
        }
        self.init(lines, headings: headings, fileStarts: fileStarts)
    }

    /// Commands and what each printed, one after the other.
    init(_ runs: [CodeRun]) {
        var lines: [(text: String, tone: CodeTone)] = []
        var inks: [CodeInk] = []
        var offset = 0
        func add(_ text: String, _ tone: CodeTone) {
            lines.append((text, tone))
            offset += DisplayText.line(text).utf16.count + 1
        }
        for run in runs {
            for (index, line) in run.command.split(separator: "\n").enumerated() {
                add((index == 0 ? "$" : " ") + line, .command)
            }
            for line in TaskLog.lines(of: run.output) {
                var place = offset
                for piece in line.runs {
                    let length = piece.text.utf16.count
                    if let color = piece.color, color > 0 { inks.append(CodeInk(location: place, length: length, color: color)) }
                    place += length
                }
                add(line.text, .output)
            }
        }
        self.init(lines, inks: inks)
    }

    /// Lines that each read as a tone.
    init(
        _ lines: [(text: String, tone: CodeTone)], inks: [CodeInk] = [], headings: [Int: CodeHeading] = [:],
        fileStarts: [String: Int] = [:]
    ) {
        let tones = lines.map(\.tone)
        self.init(lines: lines.map { DisplayText.line($0.text) }, tones: tones.allSatisfy { $0 == .plain } ? [] : tones,
                  inks: inks, headings: headings, fileStarts: fileStarts)
    }

    private init(
        lines: [String], tones: [CodeTone], spans: [SyntaxSpan] = [], inks: [CodeInk] = [],
        headings: [Int: CodeHeading] = [:], numbered: Bool = false, firstLine: Int = 1, fileStarts: [String: Int] = [:]
    ) {
        var starts: [Int] = []
        var indents: [Int] = []
        var indentLengths: [Int] = []
        var widest = 0
        starts.reserveCapacity(lines.count)
        indents.reserveCapacity(lines.count)
        var offset = 0
        for (index, line) in lines.enumerated() {
            starts.append(offset)
            offset += line.utf16.count + 1
            let signed = tones.indices.contains(index) && tones[index].isSigned
            var indent = 0
            var indentLength = 0
            var columns = 0
            var leading = true
            for scalar in line.unicodeScalars {
                // A diff's sign stands clear of the code, which starts after
                // it: it takes two columns.
                let isSign = signed && columns == 0
                let width = isSign ? 2 : scalar == "\t" ? 4 - columns % 4 : (scalar.value < 0x1100 ? 1 : 2)
                if leading {
                    if isSign || scalar == " " || scalar == "\t" { indent += width; indentLength += 1 } else { leading = false }
                }
                columns += width
            }
            indents.append(indent)
            indentLengths.append(indentLength)
            widest = max(widest, columns)
        }
        text = lines.joined(separator: "\n")
        lineStarts = starts.isEmpty ? [0] : starts
        self.tones = tones
        self.indents = indents.isEmpty ? [0] : indents
        self.indentLengths = indentLengths.isEmpty ? [0] : indentLengths
        self.spans = spans
        self.inks = inks
        self.headings = headings
        self.numbered = numbered
        self.firstLine = firstLine
        self.fileStarts = fileStarts
        widestColumns = widest
    }

    /// The line that holds UTF-16 offset `offset`.
    func line(at offset: Int) -> Int {
        var low = 0
        var high = lineStarts.count - 1
        while low < high {
            let mid = (low + high + 1) / 2
            if lineStarts[mid] <= offset { low = mid } else { high = mid - 1 }
        }
        return low
    }

    func tone(ofLine line: Int) -> CodeTone {
        tones.indices.contains(line) ? tones[line] : .plain
    }

    /// How many of its first lines read and look just as `old`'s do, where
    /// both are what commands printed: more of it leaves them as they were.
    func linesKept(from old: CodeDocument) -> Int {
        for one in [self, old] where one.numbered || one.tones.isEmpty || !one.spans.isEmpty || !one.headings.isEmpty { return 0 }
        var a = text, b = old.text
        // Lines that are whole in both: each ends in both with its newline.
        var kept = a.withUTF8 { a in
            b.withUTF8 { b in
                var lines = 0, i = 0
                let shared = min(a.count, b.count)
                while i < shared, a[i] == b[i] {
                    if a[i] == 0x0A { lines += 1 }
                    i += 1
                }
                return lines
            }
        }
        kept = zip(tones, old.tones).prefix(kept).prefix { $0 == $1 }.count
        // A colour that came or went over the same words.
        let inks = zip(inks, old.inks).prefix { $0 == $1 }.count
        for one in [self, old] where inks < one.inks.count { kept = min(kept, one.line(at: one.inks[inks].location)) }
        return kept
    }
}
