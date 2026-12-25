import Foundation

/// A message's Markdown, read into the blocks it is laid out in. Only the
/// block syntax agents write is read here; what is inside a paragraph
/// (bold, code, links) stays Markdown until its view draws it.
///
/// A message that grows at its end keeps every block but the last as it
/// was: only that one is drawn again, and `MarkdownReader` reads only on.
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
        var reader = MarkdownReader()
        return reader.blocks(of: source)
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
    /// marker never shows as itself for a moment. In code, `**` is code.
    static func closed(_ text: String) -> String {
        var isBold = false, isCode = false, afterStar = false
        for byte in text.utf8 {
            if byte == UInt8(ascii: "`") { isCode.toggle() }
            let isStar = byte == UInt8(ascii: "*") && !isCode
            if isStar, afterStar { isBold.toggle() }
            afterStar = isStar && !afterStar
        }
        // From the inside out.
        return text + (isCode ? "`" : "") + (isBold ? "**" : "")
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
            let open = line[..<turn.lowerBound].lastIndex(of: "[")
        {
            return String(source[..<open] + line[line.index(after: open)..<turn.lowerBound])
        }
        // One that closes something is put back by `closed`.
        let end = line.lastIndex { $0 != "*" && $0 != "`" }.map(line.index(after:)) ?? start
        return String(source[..<end])
    }
}
