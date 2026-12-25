import Foundation

/// Text from the machine or a link, made safe to show (the review's D5 and
/// D7): characters that change how text is ordered or that cannot be seen
/// are shown as `[U+202E]` instead of acting; one line is shown up to a
/// length; a link shows its host on a line of its own.
nonisolated enum DisplayText {
    // MARK: Invisible characters

    /// Shown escaped: the bidirectional controls (which can make
    /// "exe.txt" read as "txt.exe"), the other invisible format characters
    /// (zero-width space, word joiner, BOM, …), line and paragraph
    /// separators, and control characters. Kept: tab, and the zero-width
    /// joiner and non-joiner, which only shape the letters or emoji around
    /// them.
    static func isEscaped(_ scalar: Unicode.Scalar) -> Bool {
        switch scalar.value {
        case 0x09, 0x200C, 0x200D: return false
        default: break
        }
        switch scalar.properties.generalCategory {
        case .format, .control, .lineSeparator, .paragraphSeparator: return true
        default: return false
        }
    }

    /// `text` with every escaped character as `[U+XXXX]`, a line break
    /// among them: for what is one line.
    static func visible(_ text: some StringProtocol) -> String {
        guard text.unicodeScalars.contains(where: isEscaped) else { return String(text) }
        var out = String.UnicodeScalarView()
        for scalar in text.unicodeScalars {
            if isEscaped(scalar) {
                out.append(contentsOf: "[U+\(String(format: "%04X", scalar.value))]".unicodeScalars)
            } else {
                out.append(scalar)
            }
        }
        return String(out)
    }

    /// A text of any number of lines (a command, a prompt), escaped as
    /// above with its line breaks kept.
    static func text(_ text: String) -> String {
        guard text.unicodeScalars.contains(where: { $0 != "\n" && isEscaped($0) }) else { return text }
        return text.split(omittingEmptySubsequences: false) { $0 == "\n" || $0 == "\r\n" }
            .map { visible($0) }
            .joined(separator: "\n")
    }

    /// A name from the machine (a file, a path, a repository): escaped as
    /// above and at most `limit` characters.
    static func name(_ text: some StringProtocol, limit: Int = 512) -> String {
        line(text, limit: limit)
    }

    // MARK: Long lines

    /// The longest line drawn whole, in Unicode scalars.
    static let lineLimit = 4_096

    /// One line of a file or a diff as it is drawn: a final carriage
    /// return dropped, escaped as above, and past `limit` Unicode scalars
    /// cut with a marker saying how much was left out. Cut by scalars, not
    /// by characters: one character can hold any number of scalars ("a"
    /// and 200,000 combining accents), so a cut by characters is not a
    /// bound. Cost is bounded by `limit`, not by the line's length.
    static func line(_ text: some StringProtocol, limit: Int = lineLimit) -> String {
        var slice = Substring(text)
        if slice.utf8.last == 0x0D { slice = Substring(slice.unicodeScalars.dropLast()) }
        // A cheap test first: most lines are short.
        if slice.utf8.count <= limit { return visible(slice) }
        let scalars = slice.unicodeScalars
        let end = scalars.index(scalars.startIndex, offsetBy: limit, limitedBy: scalars.endIndex) ?? scalars.endIndex
        if end == scalars.endIndex { return visible(slice) }
        let shown = Substring(scalars[..<end])
        let rest = slice.utf8.count - shown.utf8.count
        return visible(shown) + "  … [\(Formats.bytes(Int64(rest))) more on this line]"
    }

    // MARK: Links

    /// What a link confirmation shows before opening outside the app.
    struct Link: Equatable, Sendable {
        /// The web address to open, when it is one (http or https with a host).
        var url: URL?
        /// The site, on its own line: as the address is sent (an
        /// international name in punycode, "xn--…").
        var host: String?
        /// The whole address as it is sent (non-ASCII percent-escaped),
        /// or the link as given when it is not a web address, escaped as
        /// above and shortened in the middle.
        var address: String
    }

    /// The longest address shown, in characters.
    static let addressLimit = 300
    /// The longest host shown, in characters.
    static let hostLimit = 80

    static func link(_ raw: String) -> Link {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        // Foundation sends the host in punycode and the rest escaped:
        // `absoluteString` is what goes over the wire, ASCII only. A host
        // with a percent escape is not a web address: it would read one
        // way here ("google.com%2Eevil.com") and resolve another, and
        // "%E3%80%82" is a full stop to some resolvers.
        if let parsed = URL(string: trimmed),
            let scheme = parsed.scheme?.lowercased(), scheme == "http" || scheme == "https",
            let sent = URL(string: parsed.absoluteString),
            let host = sent.host(percentEncoded: true), !host.isEmpty, !host.contains("%")
        {
            return Link(
                url: sent, host: hostShown(visible(host)), address: middleTruncated(visible(sent.absoluteString)))
        }
        return Link(url: nil, host: nil, address: middleTruncated(visible(trimmed)))
    }

    /// A host as shown: a long one is shortened at the front, so its end
    /// (the registrable domain, the part that says whose site it is) is
    /// always seen.
    static func hostShown(_ host: String, limit: Int = hostLimit) -> String {
        guard host.count > limit else { return host }
        return "…" + String(host.suffix(limit - 1))
    }

    /// The confirmation's message.
    static func message(_ link: Link) -> String {
        if let host = link.host {
            return "Site: \(host)\n\n\(link.address)"
        }
        return "\(link.address)\n\nOnly web addresses open from here."
    }

    static func middleTruncated(_ text: String, limit: Int = addressLimit) -> String {
        guard text.count > limit else { return text }
        let head = limit * 2 / 3, tail = limit - head
        return String(text.prefix(head)) + " … " + String(text.suffix(tail))
    }
}

nonisolated extension String {
    /// At most `limit` characters, the last an ellipsis when it was cut.
    func cut(_ limit: Int) -> String {
        count > limit ? String(prefix(max(1, limit - 1))) + "…" : self
    }
}
