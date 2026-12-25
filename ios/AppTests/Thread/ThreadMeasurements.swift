import Foundation
import NanodeClient
import NanodeProto
import NanodeSync
import Testing

/// How long the open thread's paths take, for a long one: the screen made
/// from its log, its rows laid out, a message's Markdown read as it grows.
///
/// They print times and check only that the work was done, since a time
/// depends on the machine. They run when asked for; compare two optimised
/// builds on the same quiet Mac:
///
/// ```sh
/// TEST_RUNNER_NANODE_MEASURE=1 xcodebuild test -project Nanode.xcodeproj -scheme NanodeAppTests \
///   -configuration Release ENABLE_TESTABILITY=YES -only-testing:NanodeAppTests/ThreadMeasurements …
/// ```
@Suite(.serialized, .enabled(if: ProcessInfo.processInfo.environment["NANODE_MEASURE"] != nil))
struct ThreadMeasurements {
    /// Prints the median of `runs` runs.
    private static func measure(_ name: String, runs: Int = 15, _ body: () throws -> Void) rethrows {
        var times: [Duration] = []
        for _ in 0..<runs { times.append(try ContinuousClock().measure(body)) }
        let median = times.sorted()[runs / 2] / Duration.microseconds(1)
        print("MEASURE \(name): \(String(format: "%.3f", median / 1_000)) ms")
    }

    @Test func mappingALongThread() throws {
        let (log, open) = try LongThread.make(items: 3_000)
        let inputs = log.inputs(streaming: [open: [.text: "Half an answer"]])
        var screen = ThreadMapper.screen(inputs, now: log.now)
        let same = ThreadMapper.screen(inputs, now: log.now)
        #expect(screen.entries.count > 500)
        Self.measure("map 3,000 items, one streaming") { screen = ThreadMapper.screen(inputs, now: log.now) }
        Self.measure("compare two such screens") { #expect(screen == same) }
        var rows: [TimelineRowState] = []
        Self.measure("lay out its rows") { rows = TimelineLayout.rows(screen.entries, status: screen.status) }
        let others = TimelineLayout.rows(same.entries, status: same.status)
        Self.measure("compare two such lists of rows") { #expect(rows == others) }
        let events = log.events
        Self.measure("reduce its last 400 events") {
            #expect(!ThreadTimeline(events: events.suffix(400)).entries.isEmpty)
        }
    }

    /// What a word costs, where the thread is not drawn again for it.
    @Test func takingInAWordOfALongThread() throws {
        let (log, item) = try LongThread.make(items: 3_000)
        var open = ThreadOnScreen(id: ThreadLogBuilder.threadID)
        _ = open.apply(.eventsAppended(threadID: open.id, events: log.events))
        func say(_ text: String) -> EngineUpdate {
            .streamingTexts(threadID: open.id, [StreamingText(itemID: item, kind: .text, text: text, base: 0)])
        }
        #expect(open.apply(say("Half")) == .screen)
        let row = AgentTextState(id: item, text: "Half", streaming: true)
        var said = "Half"
        Self.measure("take in 1,000 words, and put each in its row", runs: 5) {
            var taken = 0
            for n in 0..<1_000 {
                said += " \(n)"
                if open.apply(say(said)) == .words, row.with(open.words).text == said { taken += 1 }
            }
            #expect(taken == 1_000)
        }
    }

    @Test func splittingALongMessage() {
        let code = (0..<3_000).map { "    let value\($0) = compute(\($0), scale: 2) // step \($0)" }.joined(
            separator: "\n")
        let prose = (0..<120).map {
            "Paragraph \($0) says **something** about `name\($0)` and goes on for a while.\n\n- one\n- two\n"
        }
        .joined(separator: "\n")
        let long = prose + "\n```swift\n" + code + "\n```\n"
        #expect(long.utf8.count > 170_000)
        Self.measure("split a \(long.utf8.count / 1_000) KB message") {
            #expect(MarkdownBlocks.split(long).count > 300)
        }

        let words = (0..<60).map {
            "## Part \($0)\n\nIt **reads** the `file` and then\nwrites it.\n\n- one\n- two\n\n```sh\nmake \($0)\n```\n"
        }
        .joined(separator: "\n")
        let step = words.count / 1_000
        let prefixes = (1...1_000).map { String(words.prefix($0 * step)) }
        Self.measure("split 1,000 growing prefixes, to \(words.utf8.count) bytes", runs: 5) {
            for prefix in prefixes { #expect(!MarkdownBlocks.split(prefix).isEmpty) }
        }
        Self.measure("read 1,000 growing prefixes on", runs: 5) {
            var reader = MarkdownReader()
            for prefix in prefixes { #expect(reader.blocks(of: prefix).count > 0) }
        }
        let growing = (1...100).map { String(long.prefix(long.count - 100 + $0)) }
        Self.measure("read the last 100 letters of the long message on", runs: 5) {
            var reader = MarkdownReader()
            for text in growing { #expect(reader.blocks(of: text).count > 0) }
        }
    }
}

/// A thread as they get after a day's work.
enum LongThread {
    /// Its log, and the id of the message still being written at its end.
    static func make(items: Int) throws -> (log: ThreadLogBuilder, open: String) {
        var log = ThreadLogBuilder()
        let output = (0..<12).map { " ✓ tests/unit/limiter-\($0).test.ts (22 tests) 31ms" }.joined(separator: "\n")
        for i in 0..<items {
            if i % 40 == 0 {
                if i > 0 { try log.endTurn() }
                try log.startTurn("Now look at part \(i / 40)")
            }
            switch i % 8 {
            case 0: try log.think("i\(i)", "**Reading the limiter** first, then the tests that cover it.")
            case 1, 4: try log.run(.shell("i\(i)", "pnpm vitest run tests/unit/limiter-\(i).test.ts"), output: output)
            case 2, 3:
                try log.run(
                    .init(
                        id: "i\(i)", title: "src/\(i).ts", tool: "Read", channel: .files,
                        input: ["file_path": .string("src/\(i).ts")]), output: output)
            case 5:
                try log.run(
                    .edit("i\(i)", "src/limiter.ts", from: "const a = \(i)", to: "const a = \(i + 1)\nconst b = 2"))
            case 6:
                try log.run(
                    .init(
                        id: "i\(i)", title: "Look something up", tool: "mcp__docs__lookup", channel: .nanode,
                        input: ["topic": "limits", "depth": 3]), output: output)
            default:
                try log.say(
                    "i\(i)", "The limiter is **atomic** now. It runs one script, `limit.lua`, and nothing else.")
            }
        }
        try log.add(.itemStarted(Item(id: "open", title: "Message", detail: .agentMessage(text: ""))))
        return (log, "open")
    }
}
