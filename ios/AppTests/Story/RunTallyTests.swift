import Foundation
import Testing

// What the header's panel says a run has come to.

private func step(_ id: String, _ action: StepAction, _ status: StepStatus = .ok, output: String = "") -> WorkPart {
    .step(StepState(id: id, action: action, status: status, output: output))
}

private func read(_ id: String, _ path: String) -> WorkPart { step(id, .read(path: path)) }

private func edit(_ id: String, _ path: String, _ status: StepStatus = .ok) -> WorkPart {
    step(id, .edit(path: path, changes: [TextChange(old: "a", new: "b\nc")]), status)
}

private func test(_ id: String, _ output: String, _ status: StepStatus = .ok) -> WorkPart {
    step(id, .shell(command: "pnpm test", note: nil), status, output: output)
}

private func work(_ id: String, _ parts: WorkPart...) -> ThreadEntry { .work(WorkState(id: id, parts: parts)) }

private func end(_ id: String) -> ThreadEntry { .turnEnd(TurnEndState(id: id, outcome: .completed)) }

private func asked(_ id: String, _ resolution: ApprovalAnswer) -> ThreadEntry {
    .approval(
        ApprovalState(
            id: id, kind: .pushDefaultBranch, summary: "Push", details: [], resolution: resolution, enforced: true))
}

private let pushed = ThreadEntry.landmark(
    LandmarkState(id: "push", kind: .pushed(repo: "northwind/web", branch: "main", commits: "1 → 2")))

private func tally(_ entries: ThreadEntry..., hasOlder: Bool = false) -> RunTally {
    RunTally(ThreadRun(lastOf: entries, hasOlder: hasOlder))
}

@Suite("What a run has come to")
struct RunTallyTests {
    @Test func eachSortOfWorkInAFewWords() {
        let run = tally(
            work(
                "w", read("1", "a.ts"), read("2", "b.ts"), read("3", "a.ts"), edit("4", "src/a.ts"),
                test("5", "Tests  3 passed (3)")),
            asked("q", .approved), pushed)
        #expect(run.counts[.read]?.text == "2 files")
        #expect(run.counts[.changed] == .init(text: "a.ts", added: 2, removed: 1))
        #expect(run.counts[.checked]?.text == "3 passed")
        #expect(run.counts[.asked]?.text == "you said yes")
        #expect(run.counts[.shipped]?.text == "pushed to main")
    }

    @Test func whatItHasNoneOfIsMissing() {
        let run = tally(work("w", step("1", .shell(command: "./seed.sh", note: nil))))
        #expect(run.counts.isEmpty)
    }

    @Test func aChangeThatFailedIsNoFileChanged() {
        #expect(tally(work("w", edit("1", "a.ts"), edit("2", "b.ts", .error))).counts[.changed]?.text == "a.ts")
    }

    @Test func theLastCheckSpeaksAndSaysWhenItWentBadly() {
        let bad = test("1", "Tests  2 failed | 1 passed (3)", .error), good = test("2", "Tests  3 passed (3)")
        #expect(tally(work("w", bad)).counts[.checked] == .init(text: "2 failed", isTrouble: true))
        #expect(tally(work("w", bad, good)).counts[.checked]?.isTrouble == false)
    }

    @Test func aQuestionThatWaitsAndOneThatWasTurnedDown() {
        #expect(tally(asked("q", .approved), asked("r", .pending)).counts[.asked]?.text == "waiting for you")
        #expect(tally(asked("q", .denied)).counts[.asked]?.text == "you said no")
    }

    @Test func onlyTheLastRunCounts() {
        let first = work("w", read("1", "a.ts")), second = work("x", edit("2", "b.ts"))
        // One that is over is the last until the next begins.
        #expect(tally(first, end("e")).counts[.read] != nil)
        let next = tally(first, end("e"), second)
        #expect(next.counts[.read] == nil)
        #expect(next.counts[.changed]?.text == "b.ts")
    }

    @Test func oneWhoseBeginningIsNotLoadedSaysAtLeast() {
        #expect(tally(work("w", read("1", "a.ts")), hasOlder: true).counts[.read]?.text == "at least 1 file")
        #expect(tally(end("e"), work("w", read("1", "a.ts")), hasOlder: true).counts[.read]?.text == "1 file")
    }

    @Test func theRowsOfOneSort() {
        let first = work("w", read("1", "a.ts")), second = work("x", read("2", "b.ts"), edit("3", "b.ts"))
        let question = asked("q", .approved)
        let run = ThreadRun(lastOf: [first, second, question, pushed], hasOlder: false)
        #expect(run.rows(holding: .read) == [first, second])
        #expect(run.rows(holding: .changed) == [second])
        #expect(run.rows(holding: .asked) == [question])
        #expect(run.rows(holding: .shipped) == [pushed])
    }
}
