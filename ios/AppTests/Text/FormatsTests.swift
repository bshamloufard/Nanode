import Foundation
import Testing

/// D2: a budget is read with the user's locale and refused when ambiguous.
@Suite("Dollars as typed")
nonisolated struct FormatsTests {
    struct Case: CustomTestStringConvertible, Sendable {
        let locale: String
        let text: String
        let micros: Int64?
        var testDescription: String { "\(locale) \"\(text)\" → \(micros.map(String.init) ?? "refused")" }
    }

    static let cases: [Case] = [
        // en_US: point decimal, comma grouping.
        Case(locale: "en_US", text: "12.50", micros: 12_500_000),
        Case(locale: "en_US", text: "12,50", micros: nil),  // a comma that cannot be grouping
        Case(locale: "en_US", text: "1,250", micros: 1_250_000_000),
        Case(locale: "en_US", text: "1.250,00", micros: nil),
        Case(locale: "en_US", text: "1 250,50", micros: nil),
        Case(locale: "en_US", text: "1,234.56", micros: 1_234_560_000),
        Case(locale: "en_US", text: "12.345", micros: 12_345_000),  // three decimals: kept exactly
        Case(locale: "en_US", text: "0.000001", micros: 1),
        Case(locale: "en_US", text: "1.2345678", micros: nil),  // more than six decimals
        Case(locale: "en_US", text: "$25", micros: 25_000_000),
        Case(locale: "en_US", text: " 25 ", micros: 25_000_000),
        Case(locale: "en_US", text: "0", micros: 0),
        Case(locale: "en_US", text: ".5", micros: 500_000),
        Case(locale: "en_US", text: "5.", micros: 5_000_000),
        Case(locale: "en_US", text: "", micros: nil),
        Case(locale: "en_US", text: ".", micros: nil),
        Case(locale: "en_US", text: "-5", micros: nil),
        Case(locale: "en_US", text: "abc", micros: nil),
        Case(locale: "en_US", text: "1e3", micros: nil),
        Case(locale: "en_US", text: "1.2.3", micros: nil),
        Case(locale: "en_US", text: "1,23,456", micros: nil),  // Indian grouping is not en_US's
        Case(locale: "en_US", text: ",250", micros: nil),
        Case(locale: "en_US", text: "1,,250", micros: nil),
        Case(locale: "en_US", text: "0,125", micros: nil),  // a first group of 0 is not grouping
        Case(locale: "en_US", text: "00,125", micros: nil),
        Case(locale: "en_US", text: "0.125", micros: 125_000),
        Case(locale: "en_US", text: "999999999.999999", micros: 999_999_999_999_999),
        Case(locale: "en_US", text: "1000000000", micros: nil),  // more than a billion
        Case(locale: "en_US", text: "١٢", micros: nil),  // non-ASCII digits
        // de_DE: comma decimal, point grouping.
        Case(locale: "de_DE", text: "12,50", micros: 12_500_000),
        Case(locale: "de_DE", text: "12.50", micros: nil),
        Case(locale: "de_DE", text: "1,250", micros: 1_250_000),
        Case(locale: "de_DE", text: "1.250", micros: 1_250_000_000),
        Case(locale: "de_DE", text: "1.250,00", micros: 1_250_000_000),
        Case(locale: "de_DE", text: "1.234,56", micros: 1_234_560_000),
        Case(locale: "de_DE", text: "1 250,50", micros: nil),
        Case(locale: "de_DE", text: "12,345", micros: 12_345_000),
        Case(locale: "de_DE", text: "", micros: nil),
        Case(locale: "de_DE", text: "-12,50", micros: nil),
        Case(locale: "de_DE", text: "0.125", micros: nil),
        // fr_FR: comma decimal, narrow no-break space grouping (typed as a space).
        Case(locale: "fr_FR", text: "12,50", micros: 12_500_000),
        Case(locale: "fr_FR", text: "12.50", micros: nil),
        Case(locale: "fr_FR", text: "1,250", micros: 1_250_000),
        Case(locale: "fr_FR", text: "1.250,00", micros: nil),
        Case(locale: "fr_FR", text: "1 250,50", micros: 1_250_500_000),
        Case(locale: "fr_FR", text: "1\u{202F}250,50", micros: 1_250_500_000),
        Case(locale: "fr_FR", text: "1\u{00A0}250,50", micros: 1_250_500_000),
        Case(locale: "fr_FR", text: "1 25,50", micros: nil),
        Case(locale: "fr_FR", text: "-1", micros: nil),
        Case(locale: "fr_FR", text: "0 125", micros: nil),
        // en_IN: point decimal, comma grouping in twos before the last three.
        Case(locale: "en_IN", text: "12.50", micros: 12_500_000),
        Case(locale: "en_IN", text: "12,50", micros: nil),
        Case(locale: "en_IN", text: "1,250", micros: 1_250_000_000),
        Case(locale: "en_IN", text: "1,23,456.78", micros: 123_456_780_000),
        Case(locale: "en_IN", text: "12,34,567", micros: 1_234_567_000_000),
        Case(locale: "en_IN", text: "1,234,567", micros: 1_234_567_000_000),
        Case(locale: "en_IN", text: "1,2,345", micros: nil),
        Case(locale: "en_IN", text: "1.250,00", micros: nil),
        Case(locale: "en_IN", text: "1 250,50", micros: nil),
        Case(locale: "en_IN", text: "12.3456789", micros: nil),
        Case(locale: "en_IN", text: "0,12,345", micros: nil),
    ]

    @Test(arguments: cases)
    func parses(_ c: Case) {
        #expect(Formats.micros(fromDollars: c.text, locale: Locale(identifier: c.locale)) == c.micros)
    }

    static func spaces(_ s: String) -> String {
        s.replacingOccurrences(of: "\u{00A0}", with: " ").replacingOccurrences(of: "\u{202F}", with: " ")
    }

    /// The editor shows what Save keeps, in the user's locale and without
    /// grouping, so the typed separators are never echoed back.
    @Test func preview() {
        #expect(Formats.dollarsPreview(1_250_000_000, locale: Locale(identifier: "en_US")) == "$1250.00")
        #expect(Self.spaces(Formats.dollarsPreview(1_250_000_000, locale: Locale(identifier: "de_DE"))) == "1250,00 $")
        #expect(
            Self.spaces(Formats.dollarsPreview(1_250_500_000, locale: Locale(identifier: "fr_FR"))) == "1250,50 $US")
        #expect(Formats.dollarsPreview(123_456_780_000, locale: Locale(identifier: "en_IN")) == "$123456.78")
        #expect(Formats.dollarsPreview(12_345_000, locale: Locale(identifier: "en_US")) == "$12.345")
        #expect(Formats.dollarsPreview(1, locale: Locale(identifier: "en_US")) == "$0.000001")
        #expect(Formats.dollarsPreview(12_500_000, locale: Locale(identifier: "en_IN")) == "$12.50")
    }

    /// Typed with grouping, previewed without: a user who meant a decimal sees the difference.
    @Test(arguments: [
        ("en_US", "1,250", "$1250.00"), ("de_DE", "1.250", "1250,00 $"),
        ("en_IN", "1,23,456", "$123456.00"), ("fr_FR", "1 250", "1250,00 $US"),
    ])
    func previewOfTyped(_ id: String, _ typed: String, _ shown: String) throws {
        let locale = Locale(identifier: id)
        let micros = try #require(Formats.micros(fromDollars: typed, locale: locale))
        #expect(Self.spaces(Formats.dollarsPreview(micros, locale: locale)) == shown)
    }

    /// What the parser reads back, the preview shows (no rounding on the way).
    @Test(arguments: ["en_US", "de_DE", "fr_FR", "en_IN"])
    func roundTrip(_ id: String) {
        let locale = Locale(identifier: id)
        for micros: Int64 in [1, 10_000, 12_500_000, 1_250_000_000, 123_456_780_000, 999_999_999_999_999] {
            let shown = Formats.dollarsPreview(micros, locale: locale)
                .replacingOccurrences(of: "$", with: "").replacingOccurrences(of: "US", with: "")
                .trimmingCharacters(in: .whitespaces.union(CharacterSet(charactersIn: "\u{00A0}\u{202F}")))
            #expect(Formats.micros(fromDollars: shown, locale: locale) == micros, "\(id) \(shown)")
        }
    }
}

@Suite("Lines put in and taken out")
struct LinesTests {
    @Test func aCountOfNothingIsNotSaid() {
        #expect(Formats.lines(added: 38, removed: 4) == "+38 −4")
        #expect(Formats.lines(added: 34, removed: 0) == "+34")
        #expect(Formats.lines(added: 0, removed: 2) == "−2")
        #expect(Formats.lines(added: 0, removed: 0) == nil)
    }
}

@Suite("When a limit lifts")
struct ResetsTests {
    private let calendar: Calendar = {
        var c = Calendar(identifier: .gregorian)
        c.timeZone = TimeZone(identifier: "UTC")!
        return c
    }()

    private func date(_ day: Int, _ hour: Int) -> Date {
        calendar.date(from: DateComponents(year: 2026, month: 12, day: day, hour: hour))!
    }

    @Test func todayNamesOnlyTheTime() {
        #expect(Formats.resets(date(11, 15), now: date(11, 9), calendar: calendar).hasPrefix("at "))
    }

    @Test func tomorrowSaysSo() {
        #expect(Formats.resets(date(12, 9), now: date(11, 20), calendar: calendar).hasPrefix("tomorrow at "))
    }

    @Test func laterNamesTheDay() {
        let text = Formats.resets(date(14, 9), now: date(11, 20), calendar: calendar)
        #expect(text.hasPrefix("on "))
        #expect(text.contains(" at "))
    }
}
