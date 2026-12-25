import Foundation
import NanodeClient
import NanodeProto
import NanodeSync
import Testing

/// The thread drawn once and shown with the words that came since is the
/// thread drawn anew: `ThreadMapper.screen` is what every step is held to.
@Suite("A thread's live words")
struct ThreadWordsTests {
    /// The thread as the app keeps it: drawn when something of it changed,
    /// and otherwise only its words taken in.
    private struct Shown {
        var open = ThreadOnScreen(id: Log.threadID)
        var tasks: [BackgroundTask] = []
        private var drawn: ThreadScreenState
        private var words: [String: String] = [:]
        /// How often it was drawn, and how often only words came.
        private(set) var draws = 0, wordings = 0

        init() {
            drawn = ThreadMapper.screen(Log().inputs(), now: Log.start)
        }

        private func screen(now: Date) -> ThreadScreenState {
            var inputs = Log().inputs(tasks: tasks, streaming: open.streaming)
            inputs.timeline = open.timeline
            return ThreadMapper.screen(inputs, now: now)
        }

        mutating func take(_ update: EngineUpdate) {
            switch open.apply(update) {
            case .screen: draw()
            case .words:
                words = open.words
                wordings += 1
            case .nothing: break
            }
        }

        mutating func draw() {
            (drawn, words) = (screen(now: Log.start), [:])
            draws += 1
        }

        func check(_ comment: Comment, _ location: SourceLocation = #_sourceLocation) {
            let anew = screen(now: Log.start), shown = drawn.with(words)
            #expect(shown == anew, comment, sourceLocation: location)
            // The rows are laid out from what was drawn, and grow in place.
            let rows = TimelineLayout.rows(drawn.entries, status: drawn.status)
            #expect(
                rows.map { $0.with(words) } == TimelineLayout.rows(anew.entries, status: anew.status),
                comment, sourceLocation: location)
        }
    }

    private static func words(_ id: String, _ kind: DeltaKind, _ text: String) -> EngineUpdate {
        .streaming(threadID: Log.threadID, StreamingText(itemID: id, kind: kind, text: text, base: 0))
    }

    @Test func wordsOfAMessageAreNotAReasonToDrawTheThread() throws {
        var log = Log()
        try log.startTurn()
        try log.run(.shell("c1", "ls"))
        try log.add(.itemStarted(Item(id: "m1", title: "Message", detail: .agentMessage(text: ""))))
        var shown = Shown()
        shown.take(.eventsAppended(threadID: Log.threadID, events: log.events))
        shown.check("no words yet")
        // The first ones end the work before them.
        shown.take(Self.words("m1", .text, "I"))
        shown.check("the first words")
        #expect(shown.draws == 2 && shown.wordings == 0)
        for text in ["I will", "I will look", "I will look at it"] {
            shown.take(Self.words("m1", .text, text))
            shown.check("more words")
        }
        #expect(shown.draws == 2 && shown.wordings == 3)
        // Taken back, there is no message again.
        shown.take(Self.words("m1", .text, ""))
        shown.check("no words")
        #expect(shown.draws == 3)
    }

    @Test func whatACommandPrintsAndAThoughtGrowInPlace() throws {
        var log = Log()
        try log.startTurn()
        try log.add(.itemStarted(Item(id: "t1", title: "Thinking", detail: .reasoning(text: ""))))
        try log.begin(.shell("c1", "npm test"))
        try log.begin(.subagent("a1", title: "Helper", prompt: "p"))
        try log.begin(.shell("c2", "ls", agent: "a1"))
        var shown = Shown()
        shown.take(.eventsAppended(threadID: Log.threadID, events: log.events))
        for (id, kind, text) in [
            ("c1", DeltaKind.toolOutput, "1 passed"), ("t1", .reasoning, "Hm"), ("c2", .toolOutput, "a\nb"),
            ("c1", .toolOutput, ""),
            // Not a kind of text that a call has, and so never shown.
            ("c1", .reasoning, "Hm"),
        ] {
            shown.take(Self.words(id, kind, text))
            shown.check("\(id): \(text)")
        }
        #expect(shown.wordings == 4)
    }

    /// A push can be told before the call that made it is over, and then a
    /// run's sentence holds a call that still prints.
    @Test func aFoldedRunSaysNothingOfWhatIsBeingPrinted() {
        for action: StepAction in [
            .shell(command: "git push", note: nil), .shell(command: "npm test", note: nil),
            .search(pattern: "a", path: nil),
        ] {
            let step = StepState(id: "c1", action: action, status: .running)
            let printing = step.with(["c1": "Tests  2 failed (2)"])
            #expect(printing.output != nil)
            #expect(StepWords(printing) == StepWords(step))
        }
    }

    /// Threads made up by chance: calls inside helpers, helpers that come
    /// after their calls, outcomes that fold a call into a landmark, tasks
    /// tied to their step only later, turns that end with things open.
    @Test(arguments: 0..<60)
    func shownWithItsWordsItIsTheThreadDrawnAnew(seed: UInt64) throws {
        var dice = Dice(state: seed &* 0x9E37_79B9_7F4A_7C15 &+ 1)
        var log = Log()
        var shown = Shown()
        /// What is going on: the item to end it with, and its text so far.
        var going: [(id: String, kind: DeltaKind, text: String, end: (String) -> Item)] = []
        var helpers: [String] = [], tied: [String] = [], inTurn = false, sent = 0

        func send(_ shown: inout Shown) {
            shown.take(.eventsAppended(threadID: Log.threadID, events: Array(log.events[sent...])))
            sent = log.events.count
        }
        for step in 0..<160 {
            let id = "i\(step)"
            func begin(_ call: Log.Call) throws {
                try log.begin(call)
                let (now, ok) = (log, dice.chance(4, of: 5))
                going.append(
                    (id, .toolOutput, "", { now.item(call, status: ok ? .ok : .error, output: $0, durationMs: 200) }))
                if call.channel == .agent { helpers.append(id) }
            }
            if !inTurn {
                try log.startTurn("Do \(step)")
                inTurn = true
            }
            switch dice.roll(16) {
            case 0, 1:
                try log.add(.itemStarted(Item(id: id, title: "Message", detail: .agentMessage(text: ""))))
                going.append((id, .text, "", { Item(id: id, title: "Message", detail: .agentMessage(text: $0)) }))
            case 2:
                try log.add(.itemStarted(Item(id: id, title: "Thinking", detail: .reasoning(text: ""))))
                going.append((id, .reasoning, "", { Item(id: id, title: "Thinking", detail: .reasoning(text: $0)) }))
            case 3:
                try begin(
                    .shell(id, "npm test", agent: dice.chance(1, of: 2) ? helpers.randomElement(using: &dice) : nil))
            case 4: try begin(.edit(id, "a.ts", from: "a", to: "b"))
            case 5: try begin(.shell(id, "git push"))
            case 6: try begin(.subagent(id, title: "Helper", prompt: "p"))
            case 7:
                try log.add(
                    .gitPushed(
                        GitPushed(
                            repo: "acme/web", ref: "refs/heads/fix", oldSHA: String(repeating: "a", count: 40),
                            newSHA: String(repeating: "b", count: 40))))
            case 8:
                try log.add(
                    .approvalRequested(
                        ApprovalRequested(
                            approvalID: .random(), kind: .spend, summary: "Spend?", itemID: going.last?.id)))
            case 9:
                // A task known to be a step's once the step is long there.
                guard let item = going.last(where: { $0.kind == .toolOutput })?.id, !tied.contains(item) else {
                    continue
                }
                tied.append(item)
                shown.tasks.append(Log.task("task-\(item)", item: item))
                shown.draw()
            case 10 where !going.isEmpty:
                let over = going.remove(at: dice.roll(going.count))
                try log.add(.itemCompleted(over.end(over.text + ".")))
            case 11 where dice.chance(1, of: 4):
                try log.endTurn()
                (inTurn, going) = (false, [])
            case 12: try log.userMessage("And \(step)")
            default:
                // Several at once, one of them perhaps not known yet or over.
                var texts: [StreamingText] = []
                for _ in 0...dice.roll(3) where !going.isEmpty {
                    let i = dice.roll(going.count)
                    going[i].text =
                        dice.chance(1, of: 12) ? "" : going[i].text + ["word ", "**", "line\n"][dice.roll(3)]
                    texts.append(StreamingText(itemID: going[i].id, kind: going[i].kind, text: going[i].text, base: 0))
                }
                if dice.chance(1, of: 10) {
                    texts.append(
                        StreamingText(itemID: "i\(dice.roll(step + 2))", kind: .toolOutput, text: "late", base: 0))
                }
                shown.take(.streamingTexts(threadID: Log.threadID, texts))
                shown.check("words at step \(step)")
                continue
            }
            if dice.chance(3, of: 4) { send(&shown) }
            shown.check("step \(step)")
        }
        #expect(shown.wordings > 0)
    }
}

private extension TimelineRowState {
    func with(_ words: [String: String]) -> TimelineRowState {
        var row = self
        switch content {
        case .now(let state): row.content = .now(state.with(words))
        case .entry(let entry): row.content = .entry(entry.with(words))
        }
        // Its sentence reads none of them: see `aFoldedRunSaysNothingOfWhatIsBeingPrinted`.
        row.summary = summary?.with(words)
        return row
    }
}

/// Chance that falls the same way each time.
private struct Dice: RandomNumberGenerator {
    var state: UInt64

    mutating func next() -> UInt64 {
        state ^= state << 13
        state ^= state >> 7
        state ^= state << 17
        return state
    }

    mutating func roll(_ sides: Int) -> Int { Int(next() % UInt64(sides)) }
    mutating func chance(_ hits: Int, of sides: Int) -> Bool { roll(sides) < hits }
}
