import Foundation

/// The settings' figures, written for people, and the dollars typed into
/// a budget read back as integers. Money stays in integer micro-dollars:
/// no floating point touches a stored value.
nonisolated enum Formats {
    // MARK: Money

    /// "$12.40", "$0.00", "<$0.01".
    static func money(_ micros: Int64) -> String {
        if micros <= 0 { return "$0.00" }
        if micros < 10_000 { return "<$0.01" }
        let cents = (micros + 5_000) / 10_000
        let rest = cents % 100
        return "$\(cents / 100).\(rest < 10 ? "0" : "")\(rest)"
    }

    /// A budget for its row: "No budget" for 0.
    static func budget(_ micros: Int64) -> String {
        micros <= 0 ? "No budget" : exactDollars(micros, sign: true)
    }

    /// Dollars to edit or show exactly: "12.50", "0.125" (no rounding).
    static func exactDollars(_ micros: Int64, sign: Bool = false) -> String {
        let whole = micros / 1_000_000
        var fraction = String(micros % 1_000_000)
        fraction = String(repeating: "0", count: 6 - fraction.count) + fraction
        while fraction.count > 2 && fraction.hasSuffix("0") { fraction.removeLast() }
        return "\(sign ? "$" : "")\(whole).\(fraction)"
    }

    /// Dollars as typed → micro-dollars, read with the user's locale: its
    /// decimal separator, and its grouping separator only between groups
    /// of three digits ("1,234.56"; "1.234,56" where the comma is the
    /// decimal). Nil for anything else: empty, negative, not a number, more
    /// than six decimals, more than a billion dollars, or ambiguous (a
    /// grouping separator in the wrong place, as "12,50" where the decimal
    /// is a point). Integers throughout.
    static func micros(fromDollars text: String, locale: Locale = .current) -> Int64? {
        let decimal = locale.decimalSeparator ?? "."
        var grouping = locale.groupingSeparator ?? ","
        // Space-like grouping (fr: U+202F, U+00A0) is typed as a space.
        let spaces: Set<Character> = [" ", "\u{00A0}", "\u{202F}"]
        if grouping.count == 1, let g = grouping.first, spaces.contains(g) { grouping = " " }
        var cleaned = text.trimmingCharacters(in: .whitespaces)
        if cleaned.hasPrefix("$") { cleaned.removeFirst() }
        cleaned = cleaned.trimmingCharacters(in: .whitespaces)
        cleaned = String(cleaned.map { spaces.contains($0) ? " " : $0 })
        guard !cleaned.isEmpty, decimal.count == 1, grouping.count == 1, decimal != grouping else { return nil }
        let d = decimal.first!, g = grouping.first!
        // Only digits and the two separators.
        guard cleaned.allSatisfy({ $0.isASCIIDigit || $0 == d || $0 == g }) else { return nil }
        let parts = cleaned.split(separator: d, omittingEmptySubsequences: false)
        guard parts.count <= 2 else { return nil }
        let wholeText = parts[0]
        let fractionText = parts.count == 2 ? parts[1] : ""
        guard fractionText.allSatisfy(\.isASCIIDigit), fractionText.count <= 6 else { return nil }
        guard !(wholeText.isEmpty && fractionText.isEmpty) else { return nil }
        // Groups: the first of 1 to 3 digits, the others of exactly 3.
        let groups = wholeText.split(separator: g, omittingEmptySubsequences: false)
        if groups.count > 1 {
            guard let first = groups.first, (1...3).contains(first.count),
                  groups.dropFirst().allSatisfy({ $0.count == 3 }) else { return nil }
        }
        let digits = groups.joined()
        guard digits.allSatisfy(\.isASCIIDigit), digits.count <= 9 else { return nil }
        let whole = Int64(digits.isEmpty ? "0" : digits) ?? 0
        let padded = String(fractionText) + String(repeating: "0", count: 6 - fractionText.count)
        return whole * 1_000_000 + (Int64(padded) ?? 0)
    }

    // MARK: Time

    /// "10 minutes", "3 days", "1 hour 30 minutes".
    static func duration(_ secs: Int64) -> String {
        if secs <= 0 { return "0 minutes" }
        let days = secs / 86_400, hours = (secs % 86_400) / 3_600, minutes = (secs % 3_600) / 60
        var parts: [String] = []
        if days > 0 { parts.append(plural(days, "day")) }
        if hours > 0 { parts.append(plural(hours, "hour")) }
        if minutes > 0 { parts.append(plural(minutes, "minute")) }
        if parts.isEmpty { return plural(secs, "second") }
        return parts.prefix(2).joined(separator: " ")
    }

    /// Machine time: "3h 12m", "45m", "20s".
    static func machineTime(_ secs: Int64) -> String {
        if secs < 60 { return "\(max(0, secs))s" }
        let hours = secs / 3_600, minutes = (secs % 3_600) / 60
        return hours > 0 ? "\(hours)h \(minutes)m" : "\(minutes)m"
    }

    static func plural(_ n: Int64, _ word: String) -> String { "\(n) \(word)\(n == 1 ? "" : "s")" }

    // MARK: Sizes and counts

    /// "1.4 GB", "12 KB".
    static func bytes(_ n: Int64) -> String {
        ByteCountFormatter.string(fromByteCount: max(0, n), countStyle: .file)
    }

    /// "1.2M tokens", "840 tokens".
    static func tokens(_ n: Int64) -> String {
        let value: String
        switch n {
        case ..<1_000: value = "\(max(0, n))"
        case ..<1_000_000: value = tenths(n, 1_000) + "K"
        case ..<1_000_000_000: value = tenths(n, 1_000_000) + "M"
        default: value = tenths(n, 1_000_000_000) + "B"
        }
        return "\(value) tokens"
    }

    /// `n / unit` with one decimal, in integers ("1.2", "12").
    private static func tenths(_ n: Int64, _ unit: Int64) -> String {
        let t = (n * 10 + unit / 2) / unit
        return t % 10 == 0 || t >= 100 ? "\(t / 10)" : "\(t / 10).\(t % 10)"
    }

    /// "Updated just now", "Updated 3 days ago".
    static func updated(_ date: Date, now: Date = Date()) -> String {
        let seconds = max(0, Int64(now.timeIntervalSince(date)))
        if seconds < 60 { return "Updated just now" }
        if seconds < 3_600 { return "Updated \(plural(seconds / 60, "minute")) ago" }
        if seconds < 86_400 { return "Updated \(plural(seconds / 3_600, "hour")) ago" }
        if seconds < 86_400 * 60 { return "Updated \(plural(seconds / 86_400, "day")) ago" }
        return "Updated " + date.formatted(date: .abbreviated, time: .omitted)
    }
}

private extension Character {
    nonisolated var isASCIIDigit: Bool { ("0"..."9").contains(self) }
}
