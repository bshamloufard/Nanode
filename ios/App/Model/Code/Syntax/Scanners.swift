import Foundation

// MARK: - Characters

private nonisolated enum U {
    static let newline: UInt16 = 0x0A
    static let space: UInt16 = 0x20
    static let tab: UInt16 = 0x09
    static let backslash: UInt16 = 0x5C
    static let openParen: UInt16 = 0x28
    static let dot: UInt16 = 0x2E
    static let bang: UInt16 = 0x21
    static let underscore: UInt16 = 0x5F
    static let lt: UInt16 = 0x3C
    static let gt: UInt16 = 0x3E
    static let slash: UInt16 = 0x2F
    static let eq: UInt16 = 0x3D
    static let amp: UInt16 = 0x26
    static let semicolon: UInt16 = 0x3B
    static let quote: UInt16 = 0x22
    static let apostrophe: UInt16 = 0x27
    static let hash: UInt16 = 0x23
    static let backtick: UInt16 = 0x60
    static let star: UInt16 = 0x2A
    static let openBracket: UInt16 = 0x5B
    static let closeBracket: UInt16 = 0x5D

    static func isLetter(_ c: UInt16) -> Bool { (c | 0x20) >= 0x61 && (c | 0x20) <= 0x7A }
    static func isDigit(_ c: UInt16) -> Bool { c >= 0x30 && c <= 0x39 }
    static func isUpper(_ c: UInt16) -> Bool { c >= 0x41 && c <= 0x5A }
    /// Letters beyond ASCII count as letters, so a name in any script is one word.
    static func isWordStart(_ c: UInt16) -> Bool { isLetter(c) || c == underscore || c >= 0x80 }
    static func isWord(_ c: UInt16) -> Bool { isWordStart(c) || isDigit(c) }
    static func isBlank(_ c: UInt16) -> Bool { c == space || c == tab }
}

private nonisolated extension Array where Element == UInt16 {
    func has(_ needle: [UInt16], at i: Int) -> Bool {
        guard i + needle.count <= count else { return false }
        for k in 0..<needle.count where self[i + k] != needle[k] { return false }
        return true
    }

    /// The index of `needle` at or after `i`, or nil.
    func find(_ needle: [UInt16], from i: Int, before end: Int) -> Int? {
        guard let first = needle.first else { return nil }
        var j = i
        while j + needle.count <= end {
            if self[j] == first && has(needle, at: j) { return j }
            j += 1
        }
        return nil
    }

    /// The index of the end of the line `i` is on (its newline, or `end`).
    func lineEnd(from i: Int, before end: Int) -> Int {
        var j = i
        while j < end && self[j] != U.newline { j += 1 }
        return j
    }

    /// The first index at or after `i` that is not a space or a tab.
    func skipBlanks(from i: Int, before end: Int) -> Int {
        var j = i
        while j < end && U.isBlank(self[j]) { j += 1 }
        return j
    }
}

// MARK: - Code

nonisolated struct CodeScanner {
    let units: [UInt16]
    let grammar: Grammar

    init(_ units: [UInt16], _ grammar: Grammar) {
        self.units = units
        self.grammar = grammar
    }

    func scan(_ range: Range<Int>, into out: inout [SyntaxSpan]) {
        var i = range.lowerBound
        let end = range.upperBound
        /// Only blanks since the line began: a directive may start here.
        var lineStart = true
        func emit(_ from: Int, _ to: Int, _ kind: SyntaxKind) {
            if to > from { out.append(SyntaxSpan(location: from, length: to - from, kind: kind)) }
        }
        while i < end {
            let c = units[i]
            if c == U.newline { lineStart = true; i += 1; continue }
            if U.isBlank(c) { i += 1; continue }
            let atLineStart = lineStart
            lineStart = false

            if let directive = grammar.directive, c == directive, atLineStart,
                i + 1 < end, U.isLetter(units[i + 1])
            {
                let stop = units.lineEnd(from: i, before: end)
                emit(i, stop, .meta)
                i = stop
                continue
            }
            if let comment = grammar.blockComments.first(where: { units.has($0.open, at: i) }) {
                let close = units.find(comment.close, from: i + comment.open.count, before: end)
                let stop = close.map { $0 + comment.close.count } ?? end
                emit(i, stop, .comment)
                i = stop
                continue
            }
            if grammar.lineComments.contains(where: { units.has($0, at: i) }) {
                let stop = units.lineEnd(from: i, before: end)
                emit(i, stop, .comment)
                i = stop
                continue
            }
            if let rule = grammar.strings.first(where: { units.has($0.open, at: i) }) {
                let stop = stringEnd(rule, from: i + rule.open.count, before: end)
                emit(i, stop, isKey(after: stop, before: end) ? .property : .string)
                i = stop
                continue
            }
            if grammar.numbers, U.isDigit(c) || (c == U.dot && i + 1 < end && U.isDigit(units[i + 1])) {
                let stop = numberEnd(from: i, before: end)
                emit(i, stop, .number)
                i = stop
                continue
            }
            if c == grammar.decorator || c == grammar.variable,
                i + 1 < end, U.isWordStart(units[i + 1]) || units[i + 1] == U.openBracket || units[i + 1] == 0x7B
            {
                var stop = i + 1
                if units[stop] == U.openBracket {
                    // `#[derive(Debug)]`: to the bracket that closes it.
                    var depth = 0
                    while stop < end && units[stop] != U.newline {
                        if units[stop] == U.openBracket { depth += 1 }
                        if units[stop] == U.closeBracket { depth -= 1; if depth == 0 { stop += 1; break } }
                        stop += 1
                    }
                } else if units[stop] == 0x7B {
                    // `${name}`.
                    while stop < end && units[stop] != 0x7D && units[stop] != U.newline { stop += 1 }
                    if stop < end && units[stop] == 0x7D { stop += 1 }
                } else {
                    stop = wordEnd(from: stop, before: end)
                }
                emit(i, stop, .meta)
                i = stop
                continue
            }
            if U.isWordStart(c) || grammar.identifierStart.contains(c) {
                let stop = wordEnd(from: i + 1, before: end)
                if let kind = wordKind(from: i, to: stop, before: end, atLineStart: atLineStart) {
                    emit(i, stop, kind)
                }
                i = stop
                continue
            }
            i += 1
        }
    }

    private func stringEnd(_ rule: Grammar.StringRule, from start: Int, before end: Int) -> Int {
        var j = start
        while j < end {
            let c = units[j]
            if rule.escapes && c == U.backslash { j += 2; continue }
            if c == U.newline && !rule.multiline { return j }
            if units.has(rule.close, at: j) { return j + rule.close.count }
            j += 1
        }
        return end
    }

    private func numberEnd(from start: Int, before end: Int) -> Int {
        var j = start + 1
        while j < end {
            let c = units[j]
            let previous = units[j - 1]
            if U.isWord(c) && c < 0x80 { j += 1; continue }
            if c == U.dot, j + 1 < end, U.isDigit(units[j + 1]) { j += 1; continue }
            // `1e-9`.
            if (c == 0x2D || c == 0x2B), previous | 0x20 == 0x65, !units[start..<j].contains(0x78) { j += 1; continue }
            if grammar.unitsAfterNumbers && c == 0x25 { j += 1; continue }
            break
        }
        return j
    }

    private func wordEnd(from start: Int, before end: Int) -> Int {
        var j = start
        while j < end,
            U.isWord(units[j]) || grammar.identifierExtra.contains(units[j])
                || grammar.identifierStart.contains(units[j])
        {
            j += 1
        }
        // A word does not end in an extra: `a-` in `a-b` is `a-b`, `key.` is `key`.
        while j > start, grammar.identifierExtra.contains(units[j - 1]) { j -= 1 }
        return j
    }

    /// The next thing after `i`, past blanks, is a key separator.
    private func isKey(after i: Int, before end: Int) -> Bool {
        guard !grammar.keySeparators.isEmpty else { return false }
        let j = units.skipBlanks(from: i, before: end)
        guard j < end, grammar.keySeparators.contains(units[j]) else { return false }
        // `a::b` (a path) and `a := b` are not keys; `http://` is not a key.
        if j + 1 < end, units[j + 1] == units[j] || units[j + 1] == U.slash || units[j + 1] == U.eq { return false }
        return true
    }

    private func wordKind(from start: Int, to stop: Int, before end: Int, atLineStart: Bool) -> SyntaxKind? {
        let word = String(decoding: units[start..<stop], as: UTF16.self)
        let key = grammar.caseInsensitive ? word.lowercased() : word
        if grammar.constants.contains(word) { return .constant }
        if grammar.keywords.contains(key) {
            // `type:` in JSON-ish data or a YAML key named like a keyword.
            return isKey(after: stop, before: end) ? .property : .keyword
        }
        if isKey(after: stop, before: end) { return .property }
        if grammar.types.contains(key) { return .type }
        let next = units.skipBlanks(from: stop, before: end)
        if grammar.macros, next < end, units[next] == U.bang, next + 1 < end, units[next + 1] != U.eq {
            return .function
        }
        if grammar.callsAreFunctions, next < end, units[next] == U.openParen { return .function }
        if grammar.capitalizedAreTypes, U.isUpper(units[start]), stop - start > 1,
            units[start..<stop].contains(where: { $0 >= 0x61 && $0 <= 0x7A })
        {
            return .type
        }
        return nil
    }
}

// MARK: - HTML and XML

nonisolated struct MarkupScanner {
    let units: [UInt16]

    private static let commentOpen = Array("<!--".utf16)
    private static let commentClose = Array("-->".utf16)
    private static let cdataOpen = Array("<![CDATA[".utf16)
    private static let cdataClose = Array("]]>".utf16)

    func scan(into out: inout [SyntaxSpan]) {
        let end = units.count
        var i = 0
        func emit(_ from: Int, _ to: Int, _ kind: SyntaxKind) {
            if to > from { out.append(SyntaxSpan(location: from, length: to - from, kind: kind)) }
        }
        while i < end {
            let c = units[i]
            if c == U.lt {
                if units.has(Self.commentOpen, at: i) {
                    let stop = units.find(Self.commentClose, from: i + 4, before: end).map { $0 + 3 } ?? end
                    emit(i, stop, .comment)
                    i = stop
                    continue
                }
                if units.has(Self.cdataOpen, at: i) {
                    let stop = units.find(Self.cdataClose, from: i + 9, before: end).map { $0 + 3 } ?? end
                    emit(i, stop, .string)
                    i = stop
                    continue
                }
                if i + 1 < end, units[i + 1] == U.bang || units[i + 1] == 0x3F {
                    // `<!DOCTYPE html>`, `<?xml …?>`.
                    let stop = (units.find([U.gt], from: i, before: end) ?? end - 1) + 1
                    emit(i, min(stop, end), .meta)
                    i = min(stop, end)
                    continue
                }
                if let (stop, name) = tag(at: i, into: &out) {
                    i = stop
                    // A script or a style is code in another language.
                    if let embedded = Self.embedded[name.lowercased()] {
                        let close = Array("</\(name)".utf16)
                        let codeEnd = findInsensitive(close, from: i) ?? end
                        if case .code(let grammar) = embedded.family {
                            CodeScanner(units, grammar).scan(i..<codeEnd, into: &out)
                        }
                        i = codeEnd
                    }
                    continue
                }
            }
            if c == U.amp {
                // `&amp;`, `&#160;`.
                var j = i + 1
                while j < end, j - i < 32, U.isWord(units[j]) || units[j] == U.hash { j += 1 }
                if j < end, j > i + 1, units[j] == U.semicolon {
                    emit(i, j + 1, .constant)
                    i = j + 1
                    continue
                }
            }
            i += 1
        }
    }

    private static let embedded: [String: CodeLanguage] = ["script": .javaScript, "style": .css]

    /// A tag starting at `i` (`<a href="…">`, `</p>`): its spans, the index
    /// after it and its name; nil when `<` does not start a tag.
    private func tag(at i: Int, into out: inout [SyntaxSpan]) -> (Int, String)? {
        let end = units.count
        var j = i + 1
        if j < end && units[j] == U.slash { j += 1 }
        guard j < end, U.isLetter(units[j]) else { return nil }
        let nameStart = j
        while j < end, U.isWord(units[j]) || units[j] == 0x2D || units[j] == 0x3A || units[j] == U.dot { j += 1 }
        let name = String(decoding: units[nameStart..<j], as: UTF16.self)
        let closing = units[i + 1] == U.slash
        out.append(SyntaxSpan(location: nameStart, length: j - nameStart, kind: .tag))
        // Attributes, to the `>`.
        while j < end, units[j] != U.gt {
            let c = units[j]
            if c == U.quote || c == U.apostrophe {
                let close = units.find([c], from: j + 1, before: end) ?? (end - 1)
                out.append(SyntaxSpan(location: j, length: close + 1 - j, kind: .string))
                j = close + 1
                continue
            }
            if U.isWordStart(c) || c == 0x3A || c == 0x40 {
                let start = j
                while j < end,
                    U.isWord(units[j]) || units[j] == 0x2D || units[j] == 0x3A || units[j] == U.dot || units[j] == 0x40
                { j += 1 }
                out.append(SyntaxSpan(location: start, length: j - start, kind: .property))
                continue
            }
            if c == U.lt { return (j, closing ? "" : name) }
            j += 1
        }
        let stop = min(j + 1, end)
        // A self-closing `<script />` holds no code.
        let selfClosing = j > 0 && j < end && units[j - 1] == U.slash
        return (stop, closing || selfClosing ? "" : name)
    }

    private func findInsensitive(_ needle: [UInt16], from i: Int) -> Int? {
        let end = units.count
        var j = i
        while j + needle.count <= end {
            var match = true
            for k in 0..<needle.count where units[j + k] | 0x20 != needle[k] | 0x20 {
                match = false
                break
            }
            if match { return j }
            j += 1
        }
        return nil
    }
}

// MARK: - Markdown

nonisolated struct MarkdownScanner {
    let units: [UInt16]

    func scan(into out: inout [SyntaxSpan]) {
        let end = units.count
        var i = 0
        var fence: [UInt16]?
        func emit(_ from: Int, _ to: Int, _ kind: SyntaxKind) {
            if to > from { out.append(SyntaxSpan(location: from, length: to - from, kind: kind)) }
        }
        while i < end {
            let lineEnd = units.lineEnd(from: i, before: end)
            let first = units.skipBlanks(from: i, before: lineEnd)
            let line = Array(units[first..<lineEnd])
            if let open = fence {
                emit(i, lineEnd, line.starts(with: open) ? .meta : .string)
                if line.starts(with: open) { fence = nil }
            } else if line.starts(with: Array("```".utf16)) || line.starts(with: Array("~~~".utf16)) {
                fence = Array(line.prefix(3))
                emit(i, lineEnd, .meta)
            } else if line.first == U.hash {
                emit(first, lineEnd, .keyword)
            } else if line.first == U.gt {
                emit(first, lineEnd, .comment)
            } else {
                if let marker = line.first, marker == 0x2D || marker == U.star || marker == 0x2B,
                    line.count > 1, line[1] == U.space
                {
                    emit(first, first + 1, .meta)
                }
                inline(from: first, to: lineEnd, into: &out)
            }
            i = lineEnd + 1
        }
    }

    /// `code`, and a link's address.
    private func inline(from start: Int, to end: Int, into out: inout [SyntaxSpan]) {
        var j = start
        while j < end {
            let c = units[j]
            if c == U.backtick, let close = units.find([U.backtick], from: j + 1, before: end) {
                out.append(SyntaxSpan(location: j, length: close + 1 - j, kind: .string))
                j = close + 1
                continue
            }
            if c == U.closeBracket, j + 1 < end, units[j + 1] == U.openParen,
                let close = units.find([0x29], from: j + 2, before: end)
            {
                out.append(SyntaxSpan(location: j + 1, length: close + 1 - (j + 1), kind: .function))
                j = close + 1
                continue
            }
            j += 1
        }
    }
}
