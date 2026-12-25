import Foundation
import NanodeProto
import Testing

/// What a thread's log gives the rows of its machine, and which of them the
/// agent is on.
struct MachineWorkTests {
    private func work(_ log: ThreadLogBuilder) -> MachineWork {
        let screen = ThreadMapper.screen(log.inputs(), now: log.now)
        return MachineWork(screen.entries, status: screen.status)
    }

    private func edited() throws -> ThreadLogBuilder {
        var log = ThreadLogBuilder()
        try log.startTurn()
        try log.run(.edit("e", "src/limiter.ts", from: "a", to: "b\nc"))
        return log
    }

    @Test func theRowsSayWhatWasDoneLast() throws {
        var log = try edited()
        try log.run(.shell("t", "pnpm test"), output: "Tests  241 passed (241)")
        let work = work(log)
        #expect((work.added, work.removed) == (2, 1))
        #expect(work.lastCommand == "pnpm test · 241 passed")
        #expect(work.diff.files.map(\.change.path) == ["src/limiter.ts"])
    }

    @Test func theyKnowWhereTheAgentIs() throws {
        var log = try edited()
        try log.begin(.shell("t", "pnpm test"))
        #expect(work(log).here == .terminal)
        #expect(work(log).doing == .step("Running the tests"))
        try log.finish(.shell("t", "pnpm test"))
        try log.begin(.edit("f", "src/routes.ts", from: "a", to: "b"))
        #expect(work(log).here == .changes)
    }

    @Test func theWholeDiffIsNotCountedOnTopOfItsEdits() throws {
        var log = try edited()
        try log.endTurn()
        let screen = ThreadMapper.screen(log.inputs(), now: log.now)
        guard case .turnEnd(let end)? = screen.entries.last(where: { if case .turnEnd = $0 { true } else { false } })
        else {
            Issue.record("The run has no end")
            return
        }
        var file = FileDiffState(path: "src/limiter.ts")
        file.add("a", .removed)
        file.add("b", .added)
        file.add("c", .added)
        let diff = [RepoDiffState(path: "api", base: "4e1c9a2", files: [file], text: "", truncated: false)]
        let work = MachineWork(
            ThreadMapper.withChanges(screen.entries, read: [end.id: diff], mayAsk: false), status: nil)
        #expect(work.changes != nil)
        #expect((work.added, work.removed) == (2, 1))
    }

    @Test func aRunWithNothingForARowLeavesItAsItWas() throws {
        var log = try edited()
        try log.endTurn()
        try log.startTurn("And now the tests")
        try log.run(.shell("t", "pnpm test"))
        #expect((work(log).added, work(log).removed) == (2, 1))
        // Its own edits stand alone, not on top of the earlier ones.
        try log.run(.edit("f", "src/routes.ts", from: "a", to: "b"))
        #expect((work(log).added, work(log).removed) == (1, 1))
    }

    @Test func anEditThatFailedChangedNothing() throws {
        var log = ThreadLogBuilder()
        try log.startTurn()
        let edit = ThreadLogBuilder.Call.edit("e", "a.ts", from: "a", to: "b")
        try log.begin(edit)
        try log.finish(edit, status: .error, output: "String not found")
        #expect(!work(log).hasChanges)
    }
}
