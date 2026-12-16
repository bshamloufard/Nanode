import Foundation

/// A message's Markdown, read into the blocks it is laid out in. Only the
/// block syntax agents write is read here; what is inside a paragraph
/// (bold, code, links) stays Markdown until its view draws it.
///
/// Reading is one pass over the lines, and a message that grows at its end
/// keeps every block but the last as it was: only that one is drawn again.
nonisolated enum MarkdownBlocks {
    enum Block: Sendable, Equatable {
        case paragraph(String)
        case heading(String, level: Int)
        /// One item of a list. Items are blocks of their own, so a long
        /// list that streams costs one item at a time.
        case item(Item)
        case quote(String)
        case code(String, language: String?)
        /// Rows of cells; the first is the header when the table has one.
        case table([[String]], hasHeader: Bool)
        case rule
    }

    struct Item: Sendable, Equatable {
        var marker: Marker
        /// 0 for an item of the outer list.
        var depth: Int
        var text: String
    }

    enum Marker: Sendable, Equatable {
        case bullet
        /// As it was written: "1.", "2)".
        case number(String)
        case task(done: Bool)
    }

    static func split(_ source: String) -> [Block] {
        var reader = BlockReader()
        for line in source.split(separator: "\n", omittingEmptySubsequences: false) { reader.read(line) }
        return reader.finish()
    }

    /// The words of some Markdown without its markers, for where it is
    /// told in a line or two.
    static func words(_ source: String) -> String {
        split(source).compactMap { block -> String? in
            switch block {
            case .paragraph(let text), .heading(let text, _), .quote(let text): plain(text)
            case .item(let item): plain(item.text)
            case .code(let code, _): code
            case .table(let rows, _): rows.map { $0.map(plain).joined(separator: " · ") }.joined(separator: "\n")
            case .rule: nil
            }
        }.joined(separator: "\n")
    }

    /// Inline Markdown without its markers. Text with none is not parsed.
    private static func plain(_ text: String) -> String {
        guard text.utf8.contains(where: { $0 == 0x2A || $0 == 0x5F || $0 == 0x60 || $0 == 0x5B || $0 == 0x5C }) else {
            return text
        }
        guard let parsed = try? AttributedString(markdown: closed(text), options: inlineOptions) else { return text }
        return String(parsed.characters)
    }

    static let inlineOptions = AttributedString.MarkdownParsingOptions(
        allowsExtendedAttributes: false,
        interpretedSyntax: .inlineOnlyPreservingWhitespace,
        failurePolicy: .returnPartiallyParsedIfPossible)

    /// While text streams, an unfinished `**` or backtick is closed, so a
    /// marker never shows as itself for a moment.
    static func closed(_ text: String) -> String {
        var closed = text
        if text.components(separatedBy: "**").count % 2 == 0 { closed += "**" }
        if text.utf8.count(where: { $0 == 0x60 }) % 2 == 1 { closed += "`" }
        return closed
    }

    /// What there is to show of a message that is still arriving: all of
    /// it, but for markers at its very end that mark nothing yet ("-",
    /// "##", "**") and the address of a link that is not whole. They would
    /// show as themselves for a moment and then turn into something else.
    static func arriving(_ source: String) -> String {
        let start = source.lastIndex(where: \.isNewline).map(source.index(after:)) ?? source.startIndex
        let line = source[start...]
        if BlockReader.isBareMarker(line) { return String(source[..<start]) }
        if let turn = line.range(of: "](", options: .backwards), !line[turn.upperBound...].contains(")"),
           let open = line[..<turn.lowerBound].lastIndex(of: "[") {
            return String(source[..<open] + line[line.index(after: open)..<turn.lowerBound])
        }
        // One that closes something is put back by `closed`.
        let end = line.lastIndex { $0 != "*" && $0 != "`" }.map(line.index(after:)) ?? start
        return String(source[..<end])
    }
}

// MARK: - The reader

private nonisolated struct BlockReader {
    typealias Block = MarkdownBlocks.Block

    private enum Open {
        case none
        case paragraph([Substring])
        case quote([Substring])
        case table([[String]], hasHeader: Bool)
        case item(MarkdownBlocks.Item)
        case code([Substring], language: String?, fence: Substring, indent: Int)
    }

    private var blocks: [Block] = []
    private var open = Open.none
    /// The indents of the list being read, outermost first.
    private var indents: [Int] = []

    mutating func read(_ line: Substring) {
        let line = line.last == "\r" ? line.dropLast() : line
        let trimmed = line.drop { $0 == " " || $0 == "\t" }
        let indent = line[..<trimmed.startIndex].reduce(0) { $0 + ($1 == "\t" ? 4 : 1) }

        if case .code(var lines, let language, let fence, let codeIndent) = open {
            if trimmed.hasPrefix(fence), trimmed.drop(while: { $0 == fence.first }).allSatisfy(\.isWhitespace) {
                close()
            } else {
                lines.append(line.dropFirst(min(codeIndent, indent)))
                open = .code(lines, language: language, fence: fence, indent: codeIndent)
            }
            return
        }
        if trimmed.allSatisfy(\.isWhitespace) {
            close()
            return
        }
        if let fence = Self.fence(trimmed) {
            close()
            let language = trimmed.dropFirst(fence.count).split { $0 == " " || $0 == "{" || $0 == ":" }.first
            open = .code([], language: language.map(String.init), fence: fence, indent: indent)
            return
        }
        if let heading = Self.heading(trimmed) {
            close()
            indents = []
            blocks.append(heading)
            return
        }
        if Self.isRule(trimmed) {
            close()
            indents = []
            blocks.append(.rule)
            return
        }
        if let (marker, text) = Self.marker(trimmed) {
            close()
            while let last = indents.last, indent < last { indents.removeLast() }
            if indent > (indents.last ?? -1) + (indents.isEmpty ? 0 : 1) { indents.append(indent) }
            open = .item(MarkdownBlocks.Item(marker: marker, depth: max(0, indents.count - 1), text: String(text)))
            return
        }
        if trimmed.first == ">" {
            var lines: [Substring] = []
            if case .quote(let held) = open { lines = held } else { close() }
            lines.append(trimmed.dropFirst().drop { $0 == " " })
            open = .quote(lines)
            return
        }
        if trimmed.first == "|" {
            var rows: [[String]] = [], hasHeader = false
            if case .table(let held, let header) = open { (rows, hasHeader) = (held, header) } else { close() }
            let cells = Self.cells(trimmed)
            if rows.count == 1, cells.allSatisfy(Self.isSeparator) { hasHeader = true } else { rows.append(cells) }
            open = .table(rows, hasHeader: hasHeader)
            return
        }

        switch open {
        case .paragraph(let lines): open = .paragraph(lines + [line])
        case .item(var item):
            item.text += " " + trimmed
            open = .item(item)
        default:
            close()
            // A paragraph indented under an item is more of that item.
            if indent >= 2, case .item(var item)? = blocks.last {
                blocks.removeLast()
                item.text += "\n" + trimmed
                open = .item(item)
            } else {
                indents = []
                open = .paragraph([line])
            }
        }
    }

    mutating func finish() -> [Block] {
        close()
        return blocks
    }

    private mutating func close() {
        switch open {
        case .none: break
        case .paragraph(let lines): blocks.append(.paragraph(lines.joined(separator: "\n")))
        case .quote(let lines): blocks.append(.quote(lines.joined(separator: "\n")))
        case .table(let rows, let hasHeader): blocks.append(.table(rows, hasHeader: hasHeader))
        case .item(let item): blocks.append(.item(item))
        case .code(let lines, let language, _, _):
            // A fence still streaming shows what has arrived.
            blocks.append(.code(lines.joined(separator: "\n"), language: language))
        }
        open = .none
    }

    // MARK: Lines

    private static func fence(_ line: Substring) -> Substring? {
        guard let mark = line.first, mark == "`" || mark == "~" else { return nil }
        let fence = line.prefix { $0 == mark }
        // "```code```" on one line is a code span.
        return fence.count >= 3 && !line.dropFirst(fence.count).contains("`") ? fence : nil
    }

    private static func heading(_ line: Substring) -> Block? {
        let level = line.prefix { $0 == "#" }.count
        guard (1...6).contains(level), line.dropFirst(level).first == " " else { return nil }
        var text = line.dropFirst(level).drop { $0 == " " }
        while text.last == "#" || text.last == " " { text = text.dropLast() }
        // Some models write a heading in bold as well.
        if text.count > 4, text.hasPrefix("**"), text.hasSuffix("**") { text = text.dropFirst(2).dropLast(2) }
        return .heading(String(text), level: level)
    }

    private static func isRule(_ line: Substring) -> Bool {
        guard let mark = line.first, mark == "-" || mark == "*" || mark == "_" else { return false }
        return line.count(where: { $0 == mark }) >= 3 && line.allSatisfy { $0 == mark || $0 == " " }
    }

    private static func marker(_ line: Substring) -> (MarkdownBlocks.Marker, Substring)? {
        guard let first = line.first else { return nil }
        if first == "-" || first == "*" || first == "+" || first == "•" {
            let rest = line.dropFirst()
            guard rest.first == " " else { return nil }
            let text = rest.drop { $0 == " " }
            if text.hasPrefix("[ ] ") { return (.task(done: false), text.dropFirst(4)) }
            if text.hasPrefix("[x] ") || text.hasPrefix("[X] ") { return (.task(done: true), text.dropFirst(4)) }
            return (.bullet, text)
        }
        let digits = line.prefix(while: \.isNumber)
        guard (1...3).contains(digits.count), let end = line.dropFirst(digits.count).first, end == "." || end == ")",
              line.dropFirst(digits.count + 1).first == " " else { return nil }
        return (.number(digits + String(end)), line.dropFirst(digits.count + 1).drop { $0 == " " })
    }

    /// "-", "##", "1.": what a line of a list or a heading starts with, and
    /// nothing after it yet.
    static func isBareMarker(_ line: Substring) -> Bool {
        let line = line.trimmingCharacters(in: .whitespaces)
        if (1...6).contains(line.count), line.allSatisfy({ $0 == "#" }) { return true }
        return marker(line + " ").map(\.1.isEmpty) ?? false
    }

    /// A table row's cells. A pipe in a code span or after a backslash is
    /// part of its cell.
    private static func cells(_ line: Substring) -> [String] {
        var cells: [String] = [], cell = "", inCode = false, escaped = false
        for c in line.dropFirst() {
            if escaped {
                if c != "|" { cell.append("\\") }
                cell.append(c)
                escaped = false
            } else if c == "\\" {
                escaped = true
            } else if c == "|", !inCode {
                cells.append(cell.trimmingCharacters(in: .whitespaces))
                cell = ""
            } else {
                if c == "`" { inCode.toggle() }
                cell.append(c)
            }
        }
        let last = cell.trimmingCharacters(in: .whitespaces)
        if !last.isEmpty { cells.append(last) }
        return cells
    }

    private static func isSeparator(_ cell: String) -> Bool {
        cell.contains("-") && cell.allSatisfy { $0 == "-" || $0 == ":" }
    }
}
