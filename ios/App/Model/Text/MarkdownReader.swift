import Foundation

/// Reads a message as it grows. It holds where it was after the last whole
/// line, so more of the same message costs the lines that came and not the
/// message; another one, or one that changed before its end, is read anew.
/// Either way the blocks are those `MarkdownBlocks.split` gives.
nonisolated struct MarkdownReader {
    private var source = ""
    /// How much of `source` has been read for good, in UTF-8 up to and with
    /// the last line feed, and the reader as it was there.
    private var read = 0
    private var reader = BlockReader()

    private static let lineFeed: UInt8 = 0x0A

    mutating func blocks(of source: String) -> [MarkdownBlocks.Block] {
        var source = source
        let whole = source.withUTF8 { new in
            if !goesOn(in: new) { (read, reader) = (0, BlockReader()) }
            return new[read...].lastIndex(of: Self.lineFeed).map { $0 + 1 } ?? read
        }
        self.source = source
        let utf8 = source.utf8
        var start = utf8.index(utf8.startIndex, offsetBy: read)
        let end = utf8.index(start, offsetBy: whole - read)
        while start < end, let feed = utf8[start..<end].firstIndex(of: Self.lineFeed) {
            reader.read(source[start..<feed])
            start = utf8.index(after: feed)
        }
        read = whole
        // The line being written may turn into anything.
        var rest = reader
        rest.read(source[end...])
        return rest.finish()
    }

    /// What has been read stands unchanged at the start of `new`.
    private mutating func goesOn(in new: UnsafeBufferPointer<UInt8>) -> Bool {
        guard new.count >= read else { return false }
        return source.withUTF8 { old in read == 0 || memcmp(old.baseAddress!, new.baseAddress!, read) == 0 }
    }
}

/// Reads lines into blocks, one after another. It is where it is in the
/// message and nothing else, so a copy of it can read on from there.
nonisolated struct BlockReader {
    typealias Block = MarkdownBlocks.Block

    /// The block the next line may still belong to.
    private enum Open {
        case none
        case paragraph(Lines)
        case quote(Lines)
        case table([[String]], hasHeader: Bool)
        case item(MarkdownBlocks.Item)
        case code(Lines, Fence)
    }

    private struct Fence {
        var mark: String
        var language: String?
        /// Its own indent, which its lines have as well.
        var indent: Int
    }

    /// Lines of one block, joined as they come.
    private struct Lines {
        private(set) var text = ""
        private var isEmpty = true

        init(_ first: Substring? = nil) {
            if let first { add(first) }
        }

        mutating func add(_ line: Substring) {
            if !isEmpty { text += "\n" }
            text += line
            isEmpty = false
        }
    }

    private var blocks: [Block] = []
    private var open = Open.none
    /// The indents of the list being read, outermost first.
    private var indents: [Int] = []

    mutating func read(_ line: Substring) {
        let line = line.last == "\r" ? line.dropLast() : line
        let trimmed = line.drop { $0 == " " || $0 == "\t" }
        let indent = line[..<trimmed.startIndex].reduce(0) { $0 + ($1 == "\t" ? 4 : 1) }

        if case .code(var lines, let fence) = open {
            if trimmed.hasPrefix(fence.mark), trimmed.drop(while: { $0 == fence.mark.first }).allSatisfy(\.isWhitespace)
            {
                close()
            } else {
                // Held once, the lines grow where they are.
                open = .none
                lines.add(line.dropFirst(min(fence.indent, indent)))
                open = .code(lines, fence)
            }
            return
        }
        if trimmed.allSatisfy(\.isWhitespace) {
            close()
            return
        }
        if let mark = Self.fence(trimmed) {
            close()
            let language = trimmed.dropFirst(mark.count).split { $0 == " " || $0 == "{" || $0 == ":" }.first
            open = .code(Lines(), Fence(mark: String(mark), language: language.map(String.init), indent: indent))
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
            var lines = Lines()
            if case .quote(let held) = open { lines = held } else { close() }
            open = .none
            lines.add(trimmed.dropFirst().drop { $0 == " " })
            open = .quote(lines)
            return
        }
        if trimmed.first == "|" {
            var rows: [[String]] = [], hasHeader = false
            if case .table(let held, let header) = open { (rows, hasHeader) = (held, header) } else { close() }
            open = .none
            let cells = Self.cells(trimmed)
            if rows.count == 1, cells.allSatisfy(Self.isSeparator) { hasHeader = true } else { rows.append(cells) }
            open = .table(rows, hasHeader: hasHeader)
            return
        }

        switch open {
        case .paragraph(var lines):
            open = .none
            lines.add(line)
            open = .paragraph(lines)
        case .item(var item):
            open = .none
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
                open = .paragraph(Lines(line))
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
        case .paragraph(let lines): blocks.append(.paragraph(lines.text))
        case .quote(let lines): blocks.append(.quote(lines.text))
        case .table(let rows, let hasHeader): blocks.append(.table(rows, hasHeader: hasHeader))
        case .item(let item): blocks.append(.item(item))
        // A fence still streaming shows what has arrived.
        case .code(let lines, let fence): blocks.append(.code(lines.text, language: fence.language))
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
            line.dropFirst(digits.count + 1).first == " "
        else { return nil }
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
