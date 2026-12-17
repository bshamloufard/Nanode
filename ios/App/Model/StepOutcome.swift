import Foundation

/// What a command's output says came of it. Only summaries the tools
/// themselves print are read ("Tests  14 passed (14)", "Found 3 errors"):
/// an output without one has no outcome, and nothing is guessed from it.
nonisolated enum StepOutcome {
    struct Result: Sendable, Equatable {
        var text: String
        /// What was checked did not pass.
        var bad: Bool
    }

    /// How much of the end of an output is read: a summary comes last.
    private static let tail = 4_000

    /// `truncated`: the output was cut. One cut shorter than what is read
    /// here may lack some of a run that is told in parts.
    static func read(_ check: StepCheck, output: String, failed: Bool, truncated: Bool = false) -> Result? {
        let isPart = truncated && output.utf8.count < tail
        let lines = end(of: output).split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }
        switch check {
        case .tests: return tests(lines, isPart: isPart)
        case .types, .lint: return problems(lines, failed: failed)
        case .build: return nil
        case .several: return tests(lines, isPart: isPart) ?? problems(lines, failed: failed)
        }
    }

    /// The last lines of an output without the colours and cursor moves
    /// tools print even when nobody looks. Only for reading: what is shown
    /// is drawn as a terminal would (`TaskLog`).
    private static func end(of output: String) -> String {
        let bytes = output.utf8.suffix(tail)
        var kept: [UInt8] = []
        kept.reserveCapacity(bytes.count)
        var i = bytes.startIndex
        while i < bytes.endIndex {
            let byte = bytes[i]
            i = bytes.index(after: i)
            if byte == 0x1B {
                // `ESC [`, then parameters, then the letter that ends it.
                guard i < bytes.endIndex, bytes[i] == 0x5B else { continue }
                i = bytes.index(after: i)
                while i < bytes.endIndex, !(0x40...0x7E).contains(bytes[i]) { i = bytes.index(after: i) }
                if i < bytes.endIndex { i = bytes.index(after: i) }
            } else {
                // A line written over ends like any other.
                kept.append(byte == 0x0D ? 0x0A : byte)
            }
        }
        return String(decoding: kept, as: UTF8.self)
    }

    /// How much a search found: the lines it printed, or the count when the
    /// tool says it itself on a line of its own ("Found 12 files").
    static func matches(_ output: String) -> String {
        let lines = output.utf8.split(separator: 0x0A).filter { !$0.allSatisfy { $0 == 0x20 || $0 == 0x0D } }
        let first = lines.first.map { String($0)?.lowercased() ?? "" } ?? ""
        if first.isEmpty || first.hasPrefix("no matches") || first.hasPrefix("no files") { return Formats.matches(0) }
        if first.hasPrefix("found "), let count = first.split(separator: " ").dropFirst().first.flatMap({ Int64($0) }) {
            return Formats.matches(count)
        }
        return Formats.matches(Int64(lines.count))
    }

    // MARK: Tests

    private static func tests(_ lines: [String], isPart: Bool) -> Result? {
        var passed = 0, failed = 0, seen = false

        // cargo prints a summary per binary: together they are the run.
        for line in lines where line.hasPrefix("test result:") {
            let counts = counts(in: line)
            passed += counts.passed ?? 0
            failed += counts.failed ?? 0
            seen = true
        }
        if seen { return isPart ? nil : result(passed, failed) }

        // go prints a line per package, and a line per failed test.
        let packages = lines.filter { $0.hasPrefix("ok ") || $0.hasPrefix("ok\t") }.count
        let broken = lines.filter { $0.hasPrefix("--- FAIL") }.count
        let failedPackages = lines.filter { $0.hasPrefix("FAIL\t") }.count
        if isPart, broken + failedPackages + packages > 0 { return nil }
        if broken > 0 { return Result(text: "\(broken) failed", bad: true) }
        if failedPackages > 0 { return Result(text: Formats.plural(Int64(failedPackages), "package") + " failed", bad: true) }
        if packages > 0 { return Result(text: Formats.plural(Int64(packages), "package") + " passed", bad: false) }

        // A line that counts the tests themselves, not the files they are
        // in: "Tests  2 failed | 22 passed (24)", "Tests:  63 passed, 63 total".
        if let line = lines.last(where: { $0.hasPrefix("Tests") && $0.contains(where: \.isNumber) }) {
            let counts = counts(in: line)
            if counts.passed != nil || counts.failed != nil { return result(counts.passed ?? 0, counts.failed ?? 0) }
        }
        // "Executed 12 tests, with 1 failure", "24 examples, 0 failures",
        // "Test run with 35 tests in 4 suites passed after …".
        for line in lines.reversed() {
            let words = words(line)
            if let total = number(before: ["tests", "test", "examples", "example"], in: words),
               line.hasPrefix("Executed") || line.contains("example") || line.contains("Test run with") {
                let bad = number(before: ["failures", "failure", "issues", "issue"], in: words) ?? 0
                return result(max(0, total - bad), bad)
            }
        }
        // A summary that starts with its count, on one line or a few:
        // "20 passed (39s)", "=== 38 passed, 1 failed in 9.2s ===", "12 passing".
        for line in lines.suffix(40) {
            let words = words(line)
            guard let first = words.first, Int(first) != nil, words.count > 1, isCount(words[1]) else { continue }
            let counts = counts(in: line)
            if let count = counts.passed { passed = count; seen = true }
            if let count = counts.failed { failed = count; seen = true }
        }
        return seen ? result(passed, failed) : nil
    }

    private static func result(_ passed: Int, _ failed: Int) -> Result? {
        if failed > 0 { return Result(text: "\(failed) failed", bad: true) }
        return passed > 0 ? Result(text: "\(passed) passed", bad: false) : nil
    }

    private static let passedWords: Set<String> = ["passed", "passing", "pass"]
    private static let failedWords: Set<String> = ["failed", "failing", "fail"]
    private static func isCount(_ word: String) -> Bool { passedWords.contains(word) || failedWords.contains(word) }

    private static func counts(in line: String) -> (passed: Int?, failed: Int?) {
        let words = words(line)
        return (number(before: passedWords, in: words), number(before: failedWords, in: words))
    }

    private static func number(before names: Set<String>, in words: [String]) -> Int? {
        for i in words.indices.dropFirst() where names.contains(words[i]) {
            if let count = Int(words[i - 1]) { return count }
        }
        return nil
    }

    /// A line's words and numbers, without the signs around them.
    private static func words(_ line: String) -> [String] {
        line.lowercased().split { !$0.isLetter && !$0.isNumber }.map(String.init)
    }

    // MARK: Types and lint

    private static func problems(_ lines: [String], failed: Bool) -> Result? {
        // "Found 3 errors in 2 files.", "✖ 12 problems (3 errors, 9 warnings)",
        // "error: could not compile `x` due to 2 previous errors".
        for line in lines.reversed() {
            let words = words(line)
            if let count = number(before: ["problems", "problem"], in: words) {
                return Result(text: Formats.plural(Int64(count), "problem"), bad: failed)
            }
            if line.hasPrefix("Found ") || line.contains("could not compile") || line.hasPrefix("error: aborting") {
                let count = number(before: ["errors", "error", "previous"], in: words)
                    ?? (words.contains("previous") ? 1 : nil)
                if let count { return Result(text: Formats.plural(Int64(count), "error"), bad: count > 0 && failed) }
            }
        }
        let errors = lines.filter { $0.contains("): error TS") || $0.contains(" - error TS") }.count
        if errors > 0 { return Result(text: Formats.plural(Int64(errors), "error"), bad: true) }
        return failed ? nil : Result(text: "no problems", bad: false)
    }
}

nonisolated extension Formats {
    /// "1 match", "12 matches", "No matches".
    static func matches(_ n: Int64) -> String {
        n == 0 ? "No matches" : n == 1 ? "1 match" : "\(n) matches"
    }
}
