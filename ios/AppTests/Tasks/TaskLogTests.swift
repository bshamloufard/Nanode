import Foundation
import Testing

/// The output page's log: terminal output read into lines, followed,
/// loaded earlier and capped, with byte offsets that stay true.
@Suite("Task log")
struct TaskLogTests {
    static let esc = "\u{1B}"

    // MARK: Helpers

    /// Reads `chunks` as the page does: the first is the tail read from
    /// `start`, each next one follows it. Offsets are UTF-8 lengths, as the
    /// server counts them.
    static func follow(
        _ chunks: [String], from start: Int64 = 0,
        limit: Int = TaskLog.defaultLimitBytes
    ) -> TaskLog {
        var log = TaskLog(limitBytes: limit)
        var offset = start
        for (i, chunk) in chunks.enumerated() {
            let next = offset + Int64(chunk.utf8.count)
            if i == 0 {
                log.reset(text: chunk, offset: offset, nextOffset: next)
            } else {
                log.append(text: chunk, offset: offset, nextOffset: next)
            }
            offset = next
            expectBalanced(log)
        }
        return log
    }

    static func read(_ text: String) -> TaskLog { follow([text]) }

    /// What the cap relies on: the lines account for every held byte.
    static func expectBalanced(_ log: TaskLog, sourceLocation: SourceLocation = #_sourceLocation) {
        let sum = log.lines.reduce(Int64(0)) { $0 + Int64($1.byteCount) }
        #expect(sum == log.endOffset - log.startOffset, sourceLocation: sourceLocation)
    }

    static func texts(_ log: TaskLog) -> [String] { log.lines.map(\.text) }

    /// `text` cut into pieces at the given Unicode scalar positions.
    static func pieces(_ text: String, at cuts: [Int]) -> [String] {
        let scalars = Array(text.unicodeScalars)
        var out: [String] = []
        var from = 0
        for cut in cuts.sorted() + [scalars.count] {
            var view = String.UnicodeScalarView()
            view.append(contentsOf: scalars[from..<cut])
            out.append(String(view))
            from = cut
        }
        return out
    }

    /// A seeded generator (SplitMix64), so a failure can be replayed.
    struct SeededGenerator: RandomNumberGenerator {
        var state: UInt64
        mutating func next() -> UInt64 {
            state &+= 0x9E37_79B9_7F4A_7C15
            var z = state
            z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
            z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
            return z ^ (z >> 31)
        }
    }

    /// Everything below in one log.
    static let corpus: String = {
        let e = esc
        return "plain line\n"
            + "\(e)[31mred \(e)[1mbold red\(e)[0m back\n"
            + "\(e)[2mdim\(e)[22m normal \(e)[92mbright green\(e)[39m default\n"
            + "carried \(e)[34mblue\nstill blue\(e)[m\n"
            + "\(e)[38;5;9mnine\(e)[38;5;200m two hundred \(e)[38;2;10;20;30mtrue\(e)[48;5;1m bg \(e)[48;2;1;2;3;1mbold\(e)[0m\n"
            + "\(e)[38:5:12mcolon\(e)[38:2::1:2:3m rgb\(e)[m\n"
            + "a\(e)[2Kb\(e)[1;5Hc\(e)[?25ld\(e)]0;title\u{7}e\(e)]8;;https://example.com\(e)\\link\(e)]8;;\(e)\\f\(e)(Bg\(e)7h\(e)=i\(e)P1$r\(e)\\j\n"
            + "crlf\r\n"
            + "10%\r20%\r\(e)[32m30%\(e)[0m\r\n"
            + "spin\(e)[2K\(e)[1Gdone\n"
            + "abc\u{8}d\u{8}\u{8}xy\n"
            + "nul\u{0}bell\u{7}del\u{7F}\n"
            + "tab\there\n"
            + "bidi \u{202E}evil\u{202C} zero\u{200B}width\n"
            + "wide 日本語 é 👩‍💻\n"
            + String(repeating: "x", count: 5_000) + "\n"
            + "unfinished \(e)[33mtail"
    }()

    // MARK: Lines

    @Test func plainLinesAndAnUnfinishedLastLineThatGrowsInPlace() {
        var log = Self.read("one\ntwo\nthr")
        #expect(Self.texts(log) == ["one", "two", "thr"])
        let growing = log.lines[2].id
        log.append(text: "ee\nfour", offset: log.endOffset, nextOffset: log.endOffset + 7)
        Self.expectBalanced(log)
        #expect(Self.texts(log) == ["one", "two", "three", "four"])
        #expect(log.lines[2].id == growing)
        #expect(log.lines[3].id > growing)
        // A newline alone ends the line; nothing follows yet, so no empty line is shown.
        log.append(text: "\n", offset: log.endOffset, nextOffset: log.endOffset + 1)
        #expect(Self.texts(log) == ["one", "two", "three", "four"])
        #expect(log.lines.map(\.byteCount) == [4, 4, 6, 5])
    }

    @Test func anEmptyFirstReadHoldsNothing() {
        let log = Self.read("")
        #expect(log.isEmpty)
        #expect(log.startOffset == 0 && log.endOffset == 0)
    }

    // MARK: Styles

    @Test func coloursBoldDimAndResetAreKept() {
        let e = Self.esc
        let log = Self.read("\(e)[31mred\(e)[0m plain \(e)[1;92mbold\(e)[22m \(e)[2mdim\(e)[m end")
        #expect(log.lines.count == 1)
        #expect(
            log.lines[0].runs == [
                LogRun(text: "red", color: 1, bold: false, dim: false),
                LogRun(text: " plain ", color: nil, bold: false, dim: false),
                LogRun(text: "bold", color: 10, bold: true, dim: false),
                LogRun(text: " ", color: 10, bold: false, dim: false),
                LogRun(text: "dim", color: 10, bold: false, dim: true),
                LogRun(text: " end", color: nil, bold: false, dim: false),
            ])
    }

    /// A style is the terminal's, not the line's: it carries over a
    /// newline and from one read to the next, even when the escape that
    /// sets it is cut between them.
    @Test func aStyleCarriesOverANewlineAndAcrossAppends() {
        let e = Self.esc
        let log = Self.follow(["\(e)[34mblue\nstill", " blue\(e)[", "1mbold\nnext"])
        #expect(Self.texts(log) == ["blue", "still bluebold", "next"])
        #expect(
            log.lines[1].runs == [
                LogRun(text: "still blue", color: 4, bold: false, dim: false),
                LogRun(text: "bold", color: 4, bold: true, dim: false),
            ])
        #expect(log.lines[2].runs == [LogRun(text: "next", color: 4, bold: true, dim: false)])
    }

    @Test func extendedColoursAreConsumedWithoutGarbage() {
        let e = Self.esc
        let log = Self.read(
            "\(e)[38;5;9mA\(e)[38;5;200mB\(e)[91m\(e)[38;2;1;2;3mC\(e)[48;5;1mD\(e)[48;2;1;2;3mE"
                + "\(e)[38:5:12mF\(e)[38:2::9:9:9mG\(e)[33;48;5;2;1mH\(e)[58;5;3mI")
        #expect(log.lines[0].text == "ABCDEFGHI")
        #expect(log.lines[0].runs.map(\.color) == [9, nil, 12, nil, 3])
        // The arguments of 48 and 58 are not read as bold or dim; the 1 after them is.
        #expect(log.lines[0].runs.map(\.bold) == [false, false, false, false, true])
        #expect(log.lines[0].runs.map(\.dim) == [false, false, false, false, false])
    }

    @Test func everyOtherEscapeIsDropped() {
        let e = Self.esc
        let log = Self.read(
            "a\(e)[2Kb\(e)[1;5Hc\(e)[?25ld\(e)]0;window title\u{7}e\(e)]8;;https://example.com\(e)\\link"
                + "\(e)]8;;\(e)\\f\(e)(Bg\(e)7h\(e)=i\(e)P1$r\(e)\\j\(e)_apc\(e)\\k\(e)[>4;2ml\(e)[1 qm")
        #expect(Self.texts(log) == ["abcdelinkfghijklm"])
        // A private sequence ending in m is not a style.
        #expect(log.lines[0].runs.allSatisfy { !$0.bold && $0.color == nil })
    }

    @Test func loneControlsAreDroppedAndTabsKept() {
        let log = Self.read("a\u{0}b\u{7}c\u{1}d\u{7F}e\u{1A}f\u{0B}g\u{0C}h\tz")
        #expect(Self.texts(log) == ["abcdefgh\tz"])
    }

    /// An escape never spans a line: a newline inside one ends it.
    @Test func aNewlineEndsAnUnfinishedEscape() {
        let e = Self.esc
        #expect(Self.texts(Self.read("a\(e)[31\nb\(e)]0;title\nc")) == ["a", "b", "c"])
    }

    @Test func anUnterminatedEscapeCannotSwallowTheLog() {
        let e = Self.esc
        let payload = String(repeating: "p", count: 5_000)
        let log = Self.read("a\(e)]0;\(payload)after")
        let shown = log.lines[0].text
        #expect(shown.hasPrefix("a"))
        #expect(shown.hasSuffix("after"))
        #expect(shown.count < 1_000)
    }

    /// Wherever a read ends, an escape cut there is completed by the next
    /// read and never drawn.
    @Test func anEscapeSplitAcrossAppendsAtEveryCutShowsNothingStray() {
        let e = Self.esc
        let text = "x\(e)[1;38;5;12mA\(e)]8;;https://e.com\(e)\\B\(e)(0C\(e)[48;2;1;2;3mD\(e)[?2004hE\r\nF"
        let whole = Self.read(text)
        #expect(Self.texts(whole) == ["xABCDE", "F"])
        for cut in 0...text.unicodeScalars.count {
            let log = Self.follow(Self.pieces(text, at: [cut]))
            #expect(log.lines == whole.lines, "cut at \(cut)")
        }
    }

    // MARK: Returns and backspace

    @Test func carriageReturnsActAsATerminalWould() {
        let e = Self.esc
        #expect(Self.texts(Self.read("a\r\nb")) == ["a", "b"])
        #expect(Self.texts(Self.read("10%\r20%\r30%")) == ["30%"])
        #expect(Self.texts(Self.read("long text\rab\n")) == ["ab"])
        // Escapes after a return do not clear the line; the next character does.
        #expect(Self.texts(Self.read("50%\r\(e)[2K")) == ["50%"])
        #expect(Self.texts(Self.read("spin\(e)[2K\(e)[1Gdone")) == ["done"])
        #expect(Self.texts(Self.read("spin\(e)[Gdone \(e)[5Gstill")) == ["done still"])
    }

    /// A progress line does not flicker empty between reads: a return at
    /// the end of a read waits for what follows it.
    @Test func aTrailingReturnWaitsForTheNextRead() {
        var log = Self.follow(["40%\r"])
        #expect(Self.texts(log) == ["40%"])
        let id = log.lines[0].id
        log = Self.follow(["40%\r", "50%\r"])
        #expect(Self.texts(log) == ["50%"])
        #expect(log.lines[0].id == id)
        log = Self.follow(["done\r", "\nnext"])
        #expect(Self.texts(log) == ["done", "next"])
    }

    @Test func backspaceRemovesThePreviousCharacter() {
        #expect(Self.texts(Self.read("abc\u{8}d")) == ["abd"])
        #expect(Self.texts(Self.read("\u{8}x")) == ["x"])
        #expect(Self.texts(Self.read("ab\r\u{8}c")) == ["c"])
        #expect(Self.texts(Self.read("cafe\u{301}\u{8}!")) == ["caf!"])
        #expect(Self.texts(Self.follow(["ab", "\u{8}\u{8}\u{8}z"])) == ["z"])
    }

    // MARK: Reads out of place

    @Test func staleRepeatedAndMisplacedReadsAreIgnored() {
        var log = Self.follow(["one\ntw", "o\nthree"])
        let before = log
        // The same read again, one from before, one with a gap, one that does not end at the start.
        log.append(text: "o\nthree", offset: 6, nextOffset: 13)
        log.append(text: "one\ntw", offset: 0, nextOffset: 6)
        log.append(text: "later", offset: log.endOffset + 1, nextOffset: log.endOffset + 6)
        log.append(text: "", offset: log.endOffset, nextOffset: log.endOffset)
        log.prepend(text: "zero\n", offset: 0, nextOffset: 5)
        log.prepend(text: "x", offset: -1, nextOffset: 0)
        log.reset(text: "bad", offset: 5, nextOffset: 4)
        #expect(log == before)
    }

    // MARK: Reads that start inside the log

    /// The tail starts at an arbitrary byte, maybe inside an escape: up to
    /// the first point where the reading is surely in step nothing is
    /// shown, so the first line is a true suffix of itself, never garbage.
    @Test func aTailThatStartsInsideAnEscapeShowsNoGarbage() {
        let e = Self.esc
        let line = "\(e)[38;5;12mblue\(e)]0;a title\u{7} then \(e)[1mbold\(e)[0m end\n"
        let full = "before\n" + line + "after\n"
        let truth = "blue then bold end"
        let first = "before\n".utf8.count
        let scalars = Array(full.unicodeScalars)
        for cut in first..<(first + line.unicodeScalars.count) {
            let tail = Self.pieces(full, at: [cut])[1]
            let start = Int64(String(String.UnicodeScalarView(scalars[..<cut])).utf8.count)
            let log = Self.follow([tail], from: start)
            #expect(truth.hasSuffix(log.lines[0].text), "cut at \(cut): \(log.lines[0].text)")
            #expect(Self.texts(log).dropFirst() == ["after"])
        }
    }

    @Test func loadingEarlierJoinsTheLineCutAtTheBoundaryWithSmallerIds() {
        let full = "first\nsecond line\nthird\n"
        let cut = Int64("first\nsec".utf8.count)
        var log = Self.follow([String(full.dropFirst(Int(cut)))], from: cut)
        // "ond line" may be an escape's tail: hidden until the newline.
        #expect(Self.texts(log) == ["", "third"])
        let joinedID = log.lines[0].id
        let thirdID = log.lines[1].id
        log.prepend(text: "first\nsec", offset: 0, nextOffset: cut)
        Self.expectBalanced(log)
        #expect(Self.texts(log) == ["first", "second line", "third"])
        #expect(log.lines[1].id == joinedID)
        #expect(log.lines[2].id == thirdID)
        #expect(log.lines[0].id < joinedID)
        #expect(log.startOffset == 0)
    }

    /// The escape cut at the join is made whole: the held line's text as
    /// received is read again after the earlier bytes.
    @Test func anEscapeCutAtTheJoinIsReadWhole() {
        let e = Self.esc
        let full = "x\(e)[31mred\r\n"
        let joint = "x\(e)[3".utf8.count
        var log = Self.follow([String(full.dropFirst(joint))], from: Int64(joint))
        #expect(Self.texts(log) == [""])
        log.prepend(text: "x\(e)[3", offset: 0, nextOffset: Int64(joint))
        #expect(log.lines.count == 1)
        #expect(
            log.lines[0].runs == [
                LogRun(text: "x", color: nil, bold: false, dim: false),
                LogRun(text: "red", color: 1, bold: false, dim: false),
            ])
        Self.expectBalanced(log)
    }

    /// When the held text is all one unfinished line, reading it again
    /// also gives the right style to what follows.
    @Test func loadingEarlierIntoTheOpenLineFixesTheStyleThatFollows() {
        let e = Self.esc
        let joint = "\(e)[3".utf8.count
        var log = Self.follow(["2mgreen"], from: Int64(joint))
        log.prepend(text: "\(e)[3", offset: 0, nextOffset: Int64(joint))
        log.append(text: " more", offset: log.endOffset, nextOffset: log.endOffset + 5)
        #expect(log.lines[0].runs == [LogRun(text: "green more", color: 2, bold: false, dim: false)])
    }

    // MARK: The cap

    @Test func theCapDropsWholeOldestLinesAndMovesTheStart() {
        var log = Self.follow(["aaaa\nbbbb\n"], limit: 12)
        #expect(Self.texts(log) == ["aaaa", "bbbb"])
        log.append(text: "cc\(Self.esc)[1mc\n", offset: 10, nextOffset: 10 + 9)
        Self.expectBalanced(log)
        // 19 bytes held past a cap of 12: "aaaa\n" (5) goes, 14 is still past it, "bbbb\n" goes.
        #expect(Self.texts(log) == ["ccc"])
        #expect(log.startOffset == 10)
        #expect(log.lines[0].byteCount == 9)
        // The last line is never dropped, however long.
        log.append(text: String(repeating: "d", count: 40), offset: 19, nextOffset: 59)
        Self.expectBalanced(log)
        #expect(log.lines.count == 1)
        #expect(log.startOffset == 19)
    }

    @Test func readingEarlierAndNotFollowingKeepEverything() {
        var log = Self.follow(["c\nd\n"], from: 4, limit: 4)
        log.prepend(text: "a\nb\n", offset: 0, nextOffset: 4)
        #expect(Self.texts(log) == ["a", "b", "c", "d"])
        log.append(text: "e\n", offset: 8, nextOffset: 10, following: false)
        #expect(Self.texts(log) == ["a", "b", "c", "d", "e"])
        #expect(log.startOffset == 0)
        // Back to following: trimmed to the cap again.
        log.append(text: "f\n", offset: 10, nextOffset: 12)
        Self.expectBalanced(log)
        #expect(Self.texts(log) == ["e", "f"])
        #expect(log.startOffset == 8)
    }

    // MARK: Safety and cost

    @Test func aHugeLineIsCutAsDisplayTextCutsIt() {
        let huge = String(repeating: "x", count: 1_000_000)
        let chunks = stride(from: 0, to: huge.count, by: 64 * 1024).map {
            String(repeating: "x", count: min(64 * 1024, huge.count - $0))
        }
        let start = Date()
        let log = Self.follow(chunks)
        #expect(Date().timeIntervalSince(start) < 1)
        #expect(log.lines.count == 1)
        #expect(log.lines[0].text == DisplayText.line(huge))
        #expect(log.lines[0].byteCount == 1_000_000)
    }

    @Test func bidiAndInvisibleCharactersAreEscaped() {
        let log = Self.read("a\u{202E}b\u{200B}c\u{2028}d 👩‍💻")
        #expect(Self.texts(log) == ["a[U+202E]b[U+200B]c[U+2028]d 👩‍💻"])
    }

    @Test func aMegabyteOfColouredOutputIsCheap() {
        let e = Self.esc
        var text = ""
        var n = 0
        while text.utf8.count < 1_000_000 {
            text += "\(e)[3\(n % 8)mline \(n)\(e)[0m \(e)[2mof output\(e)[22m\r\n"
            n += 1
        }
        let bytes = Array(text.utf8)
        var chunks: [String] = []
        var from = 0
        while from < bytes.count {
            let to = min(from + 64 * 1024, bytes.count)
            chunks.append(String(decoding: bytes[from..<to], as: UTF8.self))
            from = to
        }
        let start = Date()
        let log = Self.follow(chunks)
        #expect(Date().timeIntervalSince(start) < 2)
        // Followed past the cap: the oldest whole lines went.
        #expect(log.endOffset == Int64(bytes.count))
        #expect(log.endOffset - log.startOffset <= Int64(TaskLog.defaultLimitBytes))
        #expect(log.lines.first?.text.hasPrefix("line ") == true)
        #expect(log.lines.last?.text == "line \(n - 1) of output")
    }

    // MARK: The status line

    @Test func theLastLineForAStatus() {
        let e = Self.esc
        #expect(TaskLog.lastLine(of: "") == nil)
        #expect(TaskLog.lastLine(of: "  \n\t\n \(e)[31m \n") == nil)
        #expect(TaskLog.lastLine(of: "building\n  done  \n\n") == "done")
        #expect(TaskLog.lastLine(of: "\(e)[32mok\(e)[0m 3 tests\(e)]0;t\u{7}") == "ok 3 tests")
        #expect(TaskLog.lastLine(of: "step 1\n10%\r55%\r") == "55%")
        #expect(TaskLog.lastLine(of: "x\u{202E}y") == "x[U+202E]y")
        let long = TaskLog.lastLine(of: String(repeating: "a", count: 500), limit: 10)
        #expect(long == "aaaaaaaaa…")
    }

    // MARK: Any chunking

    /// However the server cuts the log into reads, the page shows the same.
    @Test(arguments: 0..<40 as Range<UInt64>)
    func randomChunkingsReadTheSameAsOneRead(seed: UInt64) {
        let whole = Self.read(Self.corpus)
        var generator = SeededGenerator(state: seed)
        let count = Self.corpus.unicodeScalars.count
        let cuts = (0..<Int.random(in: 1...40, using: &generator)).map { _ in
            Int.random(in: 0...count, using: &generator)
        }
        let log = Self.follow(Self.pieces(Self.corpus, at: cuts))
        #expect(log.lines == whole.lines)
        #expect(log.endOffset == whole.endOffset)
    }

    /// Read from a random tail back to the start in random "Load earlier"
    /// reads, the page shows the same text and bytes as one read. (Styles
    /// of lines inside an earlier read start from the default: the style
    /// at a read's start is unknown.)
    @Test(arguments: 0..<40 as Range<UInt64>)
    func loadingEarlierInRandomReadsReadsTheSameAsOneRead(seed: UInt64) {
        let whole = Self.read(Self.corpus)
        var generator = SeededGenerator(state: seed &+ 1_000)
        let scalars = Array(Self.corpus.unicodeScalars)
        func byteOffset(_ scalar: Int) -> Int64 {
            Int64(String(String.UnicodeScalarView(scalars[..<scalar])).utf8.count)
        }
        let cuts = Set(
            (0..<Int.random(in: 1...12, using: &generator)).map { _ in
                Int.random(in: 1..<scalars.count, using: &generator)
            }
        ).sorted()
        let parts = Self.pieces(Self.corpus, at: cuts)
        var log = TaskLog()
        log.reset(
            text: parts[parts.count - 1], offset: byteOffset(cuts[cuts.count - 1]),
            nextOffset: Int64(Self.corpus.utf8.count))
        Self.expectBalanced(log)
        for i in stride(from: cuts.count - 1, through: 0, by: -1) {
            let start = i == 0 ? 0 : byteOffset(cuts[i - 1])
            log.prepend(text: parts[i], offset: start, nextOffset: byteOffset(cuts[i]))
            Self.expectBalanced(log)
        }
        #expect(log.startOffset == 0)
        #expect(Self.texts(log) == Self.texts(whole))
        #expect(log.lines.map(\.byteCount) == whole.lines.map(\.byteCount))
        let ids = log.lines.map(\.id)
        #expect(ids == ids.sorted() && Set(ids).count == ids.count)
    }
}
