import Foundation

/// Split block structure before parsing inline markup. Keep the line intact
/// for inline rendering, even when its first token is a filename.
nonisolated enum MarkdownLayout {
    enum Block: Equatable {
        case paragraph(String)
        case heading(String)
        case list([String])
        case code(String)
    }

    static func parse(_ source: String) -> [Block] {
        var blocks = [Block]()
        var paragraph = [String]()
        var items = [String]()
        var code: [String]?
        func flush() {
            if !paragraph.isEmpty {
                blocks.append(.paragraph(paragraph.joined(separator: "\n")))
                paragraph.removeAll()
            }
            if !items.isEmpty {
                blocks.append(.list(items))
                items.removeAll()
            }
        }
        for raw in source.split(separator: "\n", omittingEmptySubsequences: false) {
            let trimmed = raw.trimmingCharacters(in: .whitespaces)
            if trimmed.hasPrefix("```") {
                if let open = code {
                    blocks.append(.code(open.joined(separator: "\n")))
                    code = nil
                } else {
                    flush()
                    code = []
                }
            } else if code != nil {
                code?.append(String(raw))
            } else if trimmed.isEmpty {
                flush()
            } else if let heading = heading(trimmed) {
                flush()
                blocks.append(.heading(heading))
            } else if isBullet(trimmed) {
                if !paragraph.isEmpty { flush() }
                items.append(String(trimmed.dropFirst(2)))
            } else if !items.isEmpty && raw.first?.isWhitespace == true {
                items[items.count - 1] += "\n" + trimmed
            } else {
                if !items.isEmpty { flush() }
                paragraph.append(trimmed.hasPrefix("> ") ? String(trimmed.dropFirst(2)) : String(raw))
            }
        }
        if let code { blocks.append(.code(code.joined(separator: "\n"))) }
        flush()
        return blocks
    }

    static func heading(_ line: String) -> String? {
        let count = line.prefix { $0 == "#" }.count
        guard (1...6).contains(count), line.dropFirst(count).first == " " else { return nil }
        return line.dropFirst(count).trimmingCharacters(in: .whitespaces)
    }

    static func isBullet(_ line: String) -> Bool {
        line.hasPrefix("- ") || line.hasPrefix("* ") || line.hasPrefix("+ ")
    }

    /// An explicit inline code span at the start of a bullet. A filename
    /// here is text, never a local file reference or an invitation to open it.
    static func fileExtension(_ item: String) -> String? {
        guard item.first == "`", let end = item.dropFirst().firstIndex(of: "`") else { return nil }
        let path = item[..<end].dropFirst()
        guard !path.contains(where: \.isWhitespace), !path.contains("://"), !path.hasSuffix("/"),
              let name = path.split(separator: "/").last, let dot = name.lastIndex(of: "."),
              dot != name.startIndex else { return nil }
        let ext = name[name.index(after: dot)...]
        guard (1...10).contains(ext.count), ext.allSatisfy({ $0.isLetter || $0.isNumber }) else { return nil }
        return ext.lowercased()
    }
}
