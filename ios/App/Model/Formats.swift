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
    /// decimal separator, and its grouping separator only between whole
    /// groups ("1,234.56"; "1.234,56" where the comma is the decimal;
    /// "1,23,456.78" in India). Nil for anything else: empty, negative, not
    /// a number, more than six decimals, more than a billion dollars, or
    /// ambiguous (a grouping separator not followed by three digits, as
    /// "12,50" where the decimal is a point). Integers throughout.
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
        guard !cleaned.isEmpty, decimal.count == 1, grouping.count == 1, decimal != grouping,
              let d = decimal.first, let g = grouping.first else { return nil }
        // Only digits and the two separators.
        guard cleaned.allSatisfy({ $0.isASCIIDigit || $0 == d || $0 == g }) else { return nil }
        let parts = cleaned.split(separator: d, omittingEmptySubsequences: false)
        guard parts.count <= 2 else { return nil }
        let wholeText = parts[0]
        let fractionText = parts.count == 2 ? parts[1] : ""
        guard fractionText.allSatisfy(\.isASCIIDigit), fractionText.count <= 6 else { return nil }
        guard !(wholeText.isEmpty && fractionText.isEmpty) else { return nil }
        let groups = wholeText.split(separator: g, omittingEmptySubsequences: false)
        if groups.count > 1 {
            // The last group of three digits; the ones before it of three,
            // or of the locale's second size (two in India); the first of
            // one digit up to that size.
            let secondary = Self.secondaryGrouping(locale)
            let middle: Set<Int> = [3, secondary]
            // A first group of 0 ("0,125") is not grouping: refused.
            guard let first = groups.first, (1...max(3, secondary)).contains(first.count),
                  first.first != "0",
                  groups.last?.count == 3,
                  groups.dropFirst().dropLast().allSatisfy({ middle.contains($0.count) }) else { return nil }
        }
        let digits = groups.joined()
        guard digits.allSatisfy(\.isASCIIDigit), digits.count <= 9 else { return nil }
        let whole = Int64(digits.isEmpty ? "0" : digits) ?? 0
        let padded = String(fractionText) + String(repeating: "0", count: 6 - fractionText.count)
        return whole * 1_000_000 + (Int64(padded) ?? 0)
    }

    /// The size of the groups before the last one: 2 where numbers are
    /// grouped as 12,34,567 (India), otherwise 3.
    private static func secondaryGrouping(_ locale: Locale) -> Int {
        let formatter = NumberFormatter()
        formatter.locale = locale
        formatter.numberStyle = .decimal
        let size = formatter.secondaryGroupingSize
        return size > 0 ? size : 3
    }

    /// An amount as the editor reads it back before Save: "$1250.00",
    /// "1250,00 $". Without grouping, so the preview never repeats the
    /// separators as typed: "1,250" read as 1250 shows "$1250.00", which a
    /// user who meant 1.25 can see is wrong. Exact (a decimal, not a
    /// floating-point number), two to six decimals.
    static func dollarsPreview(_ micros: Int64, locale: Locale = .current) -> String {
        let amount = Decimal(sign: micros < 0 ? .minus : .plus, exponent: -6, significand: Decimal(abs(micros)))
        return amount.formatted(.currency(code: "USD").locale(locale).grouping(.never).precision(.fractionLength(2...6)))
    }

    /// "12.50" with the locale's decimal separator, for the editor's hint.
    static func exampleDollars(locale: Locale = .current) -> String {
        "12\(locale.decimalSeparator ?? ".")50"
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

    /// A running clock: "0:42", "12:04", "1:02:09".
    static func clock(_ seconds: TimeInterval) -> String {
        let s = max(0, Int(seconds))
        if s >= 3600 { return String(format: "%d:%02d:%02d", s / 3600, (s / 60) % 60, s % 60) }
        return String(format: "%d:%02d", s / 60, s % 60)
    }

    static func plural(_ n: Int64, _ word: String) -> String { "\(n) \(word)\(n == 1 ? "" : "s")" }

    /// "+38 −4": lines put in and taken out. A count of nothing is not said.
    static func lines(added: Int, removed: Int) -> String? {
        let said = [added > 0 ? "+\(added)" : nil, removed > 0 ? "−\(removed)" : nil].compactMap { $0 }
        return said.isEmpty ? nil : said.joined(separator: " ")
    }

    // MARK: Sizes and counts

    /// "1.4 GB", "12 KB".
    static func bytes(_ n: Int64) -> String {
        ByteCountFormatter.string(fromByteCount: max(0, n), countStyle: .file)
    }

    /// "1.2M tokens", "840 tokens".
    static func tokens(_ n: Int64) -> String { "\(short(n)) tokens" }

    /// "1.2M", "840".
    static func short(_ n: Int64) -> String {
        switch n {
        case ..<1_000: "\(max(0, n))"
        case ..<1_000_000: tenths(n, 1_000) + "K"
        case ..<1_000_000_000: tenths(n, 1_000_000) + "M"
        default: tenths(n, 1_000_000_000) + "B"
        }
    }

    /// `n / unit` with one decimal, in integers ("1.2", "12").
    private static func tenths(_ n: Int64, _ unit: Int64) -> String {
        let t = (n * 10 + unit / 2) / unit
        return t % 10 == 0 || t >= 100 ? "\(t / 10)" : "\(t / 10).\(t % 10)"
    }

    /// "Updated just now", "Updated 3 days ago".
    static func updated(_ date: Date, now: Date = Date()) -> String {
        "Updated " + ago(date, now: now)
    }

    /// "just now", "3 days ago", or the date once it is two months old.
    static func ago(_ date: Date, now: Date = Date()) -> String {
        let seconds = max(0, Int64(now.timeIntervalSince(date)))
        if seconds < 60 { return "just now" }
        if seconds < 3_600 { return "\(plural(seconds / 60, "minute")) ago" }
        if seconds < 86_400 { return "\(plural(seconds / 3_600, "hour")) ago" }
        if seconds < 86_400 * 60 { return "\(plural(seconds / 86_400, "day")) ago" }
        return date.formatted(date: .abbreviated, time: .omitted)
    }

    /// When something in a thread happened: "Today 2:05 PM", "Yesterday
    /// 9:12 AM", "Monday 2:05 PM" within the week, else "Dec 12, 2:05 PM".
    static func moment(_ date: Date, now: Date = Date(), calendar: Calendar = .current) -> String {
        let time = date.formatted(date: .omitted, time: .shortened)
        let days = calendar.dateComponents(
            [.day], from: calendar.startOfDay(for: date), to: calendar.startOfDay(for: now)).day ?? 0
        switch days {
        case ...0: return "Today \(time)"
        case 1: return "Yesterday \(time)"
        case 2...6: return "\(date.formatted(.dateTime.weekday(.wide))) \(time)"
        default: return "\(date.formatted(.dateTime.month(.abbreviated).day())), \(time)"
        }
    }

    /// When a limit lifts: "at 3:45 PM" today, "tomorrow at 9:00 AM", or
    /// "on Dec 14 at 9:00 AM" further on.
    static func resets(_ date: Date, now: Date = Date(), calendar: Calendar = .current) -> String {
        let time = date.formatted(date: .omitted, time: .shortened)
        if calendar.isDate(date, inSameDayAs: now) { return "at \(time)" }
        if let tomorrow = calendar.date(byAdding: .day, value: 1, to: now), calendar.isDate(date, inSameDayAs: tomorrow) {
            return "tomorrow at \(time)"
        }
        return "on \(date.formatted(.dateTime.month(.abbreviated).day())) at \(time)"
    }
}

private extension Character {
    nonisolated var isASCIIDigit: Bool { ("0"..."9").contains(self) }
}
