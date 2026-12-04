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

    /// "12", "12.5", "$1,200.50" → micro-dollars. Nil when it is not an
    /// amount (at most six decimals; at most a billion dollars).
    static func micros(fromDollars text: String) -> Int64? {
        let cleaned = text.filter { !" $,\u{00A0}".contains($0) }
        guard !cleaned.isEmpty, cleaned != "." else { return nil }
        let parts = cleaned.split(separator: ".", maxSplits: 2, omittingEmptySubsequences: false)
        guard parts.count <= 2 else { return nil }
        let wholeText = parts[0], fractionText = parts.count == 2 ? parts[1] : ""
        guard wholeText.allSatisfy(\.isASCIIDigit), fractionText.allSatisfy(\.isASCIIDigit),
              wholeText.count <= 9, fractionText.count <= 6 else { return nil }
        let whole = Int64(wholeText.isEmpty ? "0" : String(wholeText)) ?? 0
        let padded = String(fractionText) + String(repeating: "0", count: 6 - fractionText.count)
        let fraction = Int64(padded) ?? 0
        return whole * 1_000_000 + fraction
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
