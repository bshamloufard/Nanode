import Foundation
import Testing

// A stretch of work as one sentence, and the beats under it.

private func call(
    _ id: String, _ command: String, _ status: StepStatus = .ok, output: String = "", exit: Int? = nil
) -> WorkPart {
    .step(StepState(
        id: id, action: .shell(command: command, note: nil), status: status, output: output, exitCode: exit))
}

private func edit(_ id: String, _ path: String, adds: Int = 1, removes: Int = 0) -> WorkPart {
    let old = (0..<removes).map { "old \($0)" }.joined(separator: "\n")
    let new = (0..<adds).map { "new \($0)" }.joined(separator: "\n")
    return .step(StepState(id: id, action: .edit(path: path, changes: [TextChange(old: old, new: new)]), status: .ok))
}

private func read(_ id: String, _ path: String) -> WorkPart {
    .step(StepState(id: id, action: .read(path: path), status: .ok))
}

private func thought(_ id: String, _ text: String = "Hm.", ms: Int64? = nil) -> WorkPart {
    .thought(ThoughtState(id: id, text: text, streaming: false, durationMs: ms))
}

private func passed(_ id: String) -> WorkPart { call(id, "pnpm test", output: "Tests  241 passed (241)") }
private func failed(_ id: String) -> WorkPart {
    call(id, "pnpm test", .error, output: "Tests  2 failed | 239 passed (241)", exit: 1)
}

private func story(_ parts: WorkPart...) -> WorkStory { WorkStory(WorkState(id: "w", parts: parts)) }

@Suite("A run in a sentence")
struct RunStoryTests {
    private func told(_ parts: WorkPart...) -> WorkStory { WorkStory(WorkState(id: "w", parts: parts), isRun: true) }

    @Test func whatChangedComesFirstAndTheLastCheckSpeaksForAll() {
        let run = told(
            read("1", "src/limiter.ts"), failed("2"), edit("3", "src/limiter.ts", adds: 3, removes: 2), failed("4"),
            edit("5", "src/routes.ts"), passed("6"), call("7", "git commit -m 'Make the limiter atomic'"))
        #expect(run.sentence == "Edited limiter.ts and routes.ts, ran the tests (241 passed), committed “Make the limiter atomic”")
        #expect((run.added, run.removed) == (4, 2))
        #expect(!run.isTrouble)
    }

    @Test func oneThatChangedNothingSaysWhatItLookedAt() {
        #expect(told(read("1", "a.ts"), read("2", "b.ts")).sentence == "Read a.ts and b.ts")
    }

    @Test func oneThatEndedBadlySaysSo() {
        let run = told(edit("1", "a.ts"), passed("2"), edit("3", "a.ts"), failed("4"))
        #expect(run.outcome == "2 failed")
        #expect(run.isTrouble)
    }
}

@Suite("A stretch of work in a sentence")
struct WorkStoryTests {
    @Test func whatWasReadChangedAndWhatCameOfIt() {
        let told = story(
            thought("t"), read("1", "src/limiter.ts"), read("2", "src/routes.ts"),
            edit("3", "src/limiter.ts", adds: 3, removes: 2), failed("4"), edit("5", "src/limiter.ts", adds: 2, removes: 1),
            passed("6"))
        #expect(told.sentence == "Read limiter.ts and routes.ts, edited limiter.ts, ran the tests twice")
        #expect(told.outcome == "241 passed")
        #expect((told.added, told.removed) == (5, 3))
        #expect(!told.isTrouble)
    }

    @Test func thingsAreToldInTheOrderTheyEnded() {
        // The tests failed before the edit: they must not read as its result.
        let before = story(failed("1"), edit("2", "a.ts"))
        #expect(before.sentence == "Ran the tests (2 failed), edited a.ts")
        #expect(!before.isTrouble)
        let after = story(edit("1", "a.ts"), failed("2"))
        #expect(after.sentence == "Edited a.ts, ran the tests")
        #expect(after.outcome == "2 failed")
        #expect(after.isTrouble)
    }

    @Test func workThatWasShippedSaysSo() {
        let told = story(passed("1"), call("2", "git commit -m 'Make the limiter atomic'"), call("3", "git push origin main"))
        #expect(told.sentence == "Ran the tests (241 passed), committed “Make the limiter atomic” and pushed main")
        let refused = story(call("1", "git commit -m 'x'"), call("2", "git push origin main", .error, exit: 128))
        #expect(refused.sentence == "Committed “x” but couldn't push main")
        #expect(refused.outcome == "Exit 128")
        #expect(refused.isTrouble)
    }

    @Test func manyOfAThingAreCounted() {
        let told = story(
            edit("1", "a.ts"), edit("2", "b.ts"), edit("3", "c.ts"), edit("4", "d.ts"),
            call("5", "pnpm lint"), call("6", "pnpm typecheck"), passed("7"))
        #expect(told.sentence.hasPrefix("Edited 4 files, ran the checks"))
        #expect(told.outcome == "241 passed")
    }

    @Test func oneFileReadAndEditedIsSaidOnce() {
        #expect(story(read("1", "a.ts"), edit("2", "a.ts")).sentence == "Read and edited a.ts")
        #expect(story(read("1", "a.ts"), read("2", "b.ts"), edit("3", "a.ts")).sentence == "Read a.ts and b.ts, edited a.ts")
        #expect(story(read("1", "b.ts"), edit("2", "a.ts")).sentence == "Read b.ts, edited a.ts")
    }

    @Test func whatTheAgentKeepsForItselfIsLeftOut() {
        let notes = edit("2", "/var/lib/nanode/notes.md")
        let alone = story(edit("1", "a.ts"))
        let told = story(edit("1", "a.ts"), notes)
        #expect(told.sentence == "Edited a.ts")
        #expect((told.added, told.removed) == (alone.added, alone.removed))
        // Nothing else was done.
        #expect(story(notes).sentence == "Updated its notes")
    }

    @Test func aWhileInTheBrowserSaysWhere() {
        func on(_ id: String, _ action: StepAction) -> WorkPart { .step(StepState(id: id, action: action, status: .ok)) }
        let open = on("1", .openPage(url: "http://localhost:3000/login"))
        let clicks = (2...5).map { on("\($0)", .page(.click("Sign in"))) }
        #expect(WorkStory(WorkState(id: "w", parts: [open] + clicks)).sentence == "Used localhost:3000/login in the browser")
        #expect(WorkStory(WorkState(id: "w", parts: clicks)).sentence == "Used the browser")
        let other = on("6", .openPage(url: "https://example.com/"))
        #expect(WorkStory(WorkState(id: "w", parts: [open] + clicks + [other])).sentence == "Used 2 pages in the browser")
        #expect(story(open, on("7", .page(.screenshot))).sentence == "Opened localhost:3000/login and took a screenshot")
        let looks = (1...3).map { on("\($0)", .screen(.look)) }
        #expect(WorkStory(WorkState(id: "w", parts: looks)).sentence == "Used the screen")
    }

    @Test func tasksStartedOneAfterAnotherAreNamedTogether() {
        func start(_ id: String, _ title: String) -> WorkPart {
            .step(StepState(id: id, action: .startTask(title: title, command: "x"), status: .ok))
        }
        #expect(story(start("1", "Dev server"), start("2", "End-to-end tests")).sentence
            == "Started Dev server and End-to-end tests")
        #expect(story(start("1", "A"), start("2", "B"), start("3", "C")).sentence == "Started 3 tasks")
    }

    @Test func onlyAThought() {
        #expect(story(thought("t", ms: 6_200)).sentence == "Thought for 6s")
        #expect(story(thought("t", ms: 300)).sentence == "Thought")
    }

    @Test func whatWasCutShortSaysSo() {
        let told = story(edit("1", "a.ts"), call("2", "pnpm test", .interrupted))
        #expect(told.sentence == "Edited a.ts, was running the tests")
        #expect(told.outcome == "Stopped")
    }

    @Test func aStoryNeverSaysMoreThanThreeThings() {
        let told = story(
            read("0", "b.ts"), call("1", "pnpm add zod"), edit("2", "a.ts"), passed("3"),
            call("4", "git commit -m 'x'"))
        // Looking around is the first thing left out, then plain commands.
        #expect(told.sentence == "Edited a.ts, ran the tests (241 passed), committed “x”")
    }
}

@Suite("The beats of a stretch of work")
struct WorkBeatTests {
    @Test func lookingAroundIsOneBeatThatUnfolds() {
        let told = story(read("1", "a.ts"), read("2", "b.ts"), call("3", "rg foo", output: "x"), edit("4", "a.ts"))
        #expect(told.beats.map(\.text) == ["Read a.ts and b.ts", "Edited a.ts"])
        #expect(told.beats[0].members.map(\.text) == ["Read a.ts", "Read b.ts", "Searched for “foo”"])
        // Ids are unique across the page, and a beat keeps its own as it grows.
        let ids = told.beats.flatMap { [$0.id] + $0.members.map(\.id) }
        #expect(Set(ids).count == ids.count)
        #expect(told.beats[0].id == "1")
    }

    @Test func editsOfOneFileInARowAreOneBeatWithAllOfThem() {
        let told = story(edit("1", "a.ts", adds: 2), edit("2", "a.ts", adds: 3, removes: 1), edit("3", "b.ts"))
        #expect(told.beats.map(\.text) == ["Edited a.ts", "Edited b.ts"])
        #expect((told.beats[0].added, told.beats[0].removed) == (5, 1))
        #expect(told.beats[0].members.isEmpty)
        #expect(told.beats[0].parts.map(\.id) == ["1", "2"])
    }

    @Test func whatEndedBadlyStandsAlone() {
        let told = story(
            read("1", "a.ts"), .step(StepState(id: "2", action: .read(path: "gone.ts"), status: .error)), read("3", "b.ts"))
        #expect(told.beats.map(\.text) == ["Read a.ts", "Couldn't read gone.ts", "Read b.ts"])
        #expect(told.beats.map(\.isTrouble) == [false, true, false])
    }

    @Test func everyPartHasTheLeafThatTellsIt() {
        let told = story(read("1", "a.ts"), read("2", "b.ts"), edit("3", "c.ts"), edit("4", "c.ts"), thought("5"))
        #expect(told.beats.leaves.count == 4)
        for id in ["1", "2", "3", "4", "5"] { #expect(told.beats.leaf(telling: id) != nil) }
        #expect(told.beats.leaf(telling: "4")?.id == "3")
    }

    @Test func readingAgainAfterAStepGivesTheSameStory() {
        let reader = WorkReader()
        var work = WorkState(id: "w", parts: [read("1", "a.ts")], isLive: true)
        _ = reader.story(of: work)
        work.parts += [edit("2", "a.ts"), passed("3")]
        #expect(reader.story(of: work) == WorkStory(work))
        work.isLive = false
        #expect(reader.story(of: work) == WorkStory(work))
    }
}

@Suite("A thought in a line")
struct ThoughtWordsTests {
    @Test func theHeadingOfThePartBeingWritten() {
        #expect(ThoughtWords.now("**Looking at the limiter**\n\nIt reads, then writes.\n\n**Planning the fix**\n\nOne")
            == "Planning the fix")
    }

    @Test func elseTheSentenceBeingWritten() {
        #expect(ThoughtWords.now("The limiter reads first. Then it writes in a second trip")
            == "Then it writes in a second trip")
        // A word or two into the next one, it stays on the last.
        #expect(ThoughtWords.now("The limiter reads first. Then")?.hasPrefix("The limiter reads first.") == true)
        #expect(ThoughtWords.now("  \n") == nil)
    }
}

@Suite("A message's blocks")
struct MarkdownBlocksTests {
    @Test func everyKindOfBlock() {
        let source = """
        ## What changed

        The limiter is **atomic** now.
        It runs one script.

        - One
          - Inside
        - [x] Done
        1. First

        > Quoted

        | File | Lines |
        | --- | ---: |
        | a.ts | 3 |

        ```ts
        const a = 1

        const b = 2
        ```
        ---
        """
        let blocks = MarkdownBlocks.split(source)
        #expect(blocks == [
            .heading("What changed", level: 2),
            .paragraph("The limiter is **atomic** now.\nIt runs one script."),
            .item(.init(marker: .bullet, depth: 0, text: "One")),
            .item(.init(marker: .bullet, depth: 1, text: "Inside")),
            .item(.init(marker: .task(done: true), depth: 0, text: "Done")),
            .item(.init(marker: .number("1."), depth: 0, text: "First")),
            .quote("Quoted"),
            .table([["File", "Lines"], ["a.ts", "3"]], hasHeader: true),
            .code("const a = 1\n\nconst b = 2", language: "ts"),
            .rule,
        ])
    }

    @Test func aFenceStillStreamingShowsWhatHasArrived() {
        #expect(MarkdownBlocks.split("Here:\n```ts\nconst a")
            == [.paragraph("Here:"), .code("const a", language: "ts")])
    }

    @Test func aMessageThatGrowsKeepsItsBlocks() {
        let source = "# One\n\nTwo is **bold**.\n\n- a\n- b\n\nThree"
        let whole = MarkdownBlocks.split(source)
        for end in source.indices {
            let part = MarkdownBlocks.split(String(source[..<end]))
            // All but the last, which is being written, are already final.
            #expect(Array(part.dropLast()) == Array(whole.prefix(max(0, part.count - 1))))
        }
    }

    @Test func whatIsStillArrivingShowsNoBareMarkers() {
        func shown(_ text: String) -> String { MarkdownBlocks.arriving(text) }
        #expect(shown("Two things:\n- ") == "Two things:\n")
        #expect(shown("Two things:\n1.") == "Two things:\n")
        #expect(shown("##") == "")
        #expect(shown("it is **") == "it is ")
        #expect(shown("run `") == "run ")
        #expect(shown("see [the fix](https://exa") == "see the fix")
        // What is whole, or has words of its own, stays.
        #expect(shown("- One") == "- One")
        #expect(shown("see [the fix](https://example.com) now") == "see [the fix](https://example.com) now")
        #expect(MarkdownBlocks.closed(shown("it is **bold**")) == "it is **bold**")
        #expect(MarkdownBlocks.split("The answer:\n42.") == [.paragraph("The answer:\n42.")])
    }

    @Test func wordsWithoutMarkers() {
        #expect(MarkdownBlocks.words("**Planning** the `fix`") == "Planning the fix")
        #expect(MarkdownBlocks.closed("it is **bo") == "it is **bo**")
    }
}
