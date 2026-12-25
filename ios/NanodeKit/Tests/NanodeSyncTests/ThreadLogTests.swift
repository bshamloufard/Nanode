import Foundation
import NanodeProto
import Testing

@testable import NanodeSync

// The tests of crates/nanode-cli/src/log.rs, ported one for one, then tests
// of what the Swift port adds.

let tid: UUIDString = "00000000-0000-0000-0000-000000000007"
let ts = Timestamp(rfc3339: "2026-12-03T01:02:03.123Z")!

func event(_ seq: Int64, _ type: String, _ data: JSONValue) -> Event {
    Event(threadID: tid, seq: seq, ts: ts, type: type, data: data)
}

func note(_ seq: Int64) -> Event {
    event(seq, "notice", ["level": "info", "code": "extension_notify", "message": "m"])
}

func item(_ seq: Int64, _ type: String, _ id: String, _ text: String) -> Event {
    event(seq, type, ["item": ["id": .string(id), "kind": "agent_message", "title": "Message", "text": .string(text)]])
}

func delta(_ id: String, _ offset: Int64, _ text: String) -> Delta {
    Delta(threadID: tid, itemID: id, kind: .text, offset: offset, text: text)
}

func caughtUp(_ seq: Int64, _ open: [(String, String, Int64)] = []) -> CaughtUp {
    CaughtUp(
        threadID: tid, seq: seq,
        openItems: open.map { OpenItem(itemID: $0.0, kind: .text, text: $0.1, textOffset: $0.2) },
        terminals: [], desktop: DesktopInfo(running: false, control: .agent))
}

func thread(_ rev: Int64, _ lastSeq: Int64) -> NanodeThread {
    NanodeThread(
        id: tid, title: "t", model: "m", state: .active, rev: rev, lastSeq: lastSeq, lastReadSeq: 0,
        lastActivityAt: ts, createdAt: ts)
}

/// A log subscribed from the start and live.
func live() -> ThreadLog {
    var log = ThreadLog(threadID: tid, afterSeq: 0)
    #expect(log.subscribing() == 0)
    log.onBaseline(thread(1, 0))
    #expect(log.onCaughtUp(caughtUp(0)) == .applied)
    return log
}

extension ThreadLog {
    var seqs: [Int64] { events.map(\.seq) }
}

@Suite("log.rs")
struct LogRsTests {
    @Test func eventsApplyInOrderAndDuplicatesAreDropped() {
        var log = live()
        #expect(log.onEvent(note(1)) == .applied)
        #expect(log.onEvent(note(2)) == .applied)
        #expect(log.onEvent(note(2)) == .duplicate)
        #expect(log.onEvent(note(1)) == .duplicate)
        #expect(log.onEvent(note(3)) == .applied)
        #expect(log.seqs == [1, 2, 3])
    }

    @Test func anEventOutOfOrderIsAGapAndIsNotApplied() {
        var log = live()
        _ = log.onEvent(note(1))
        #expect(log.onEvent(note(3)) == .gap(expected: 2, got: 3))
        #expect(log.lastApplied == 1)
        // The resubscription replays from 1; 2 then 3 apply.
        #expect(log.subscribing() == 1)
        // Leftovers of the old subscription are neither applied as gaps nor
        // make another resubscription.
        #expect(log.onEvent(note(4)) == .ignored)
        log.onBaseline(thread(2, 3))
        #expect(log.onEvent(note(2)) == .applied)
        #expect(log.onEvent(note(3)) == .applied)
        #expect(log.onCaughtUp(caughtUp(3)) == .applied)
        #expect(log.seqs == [1, 2, 3])
    }

    @Test func aNextEventFromTheOldSubscriptionStillApplies() {
        var log = live()
        _ = log.onEvent(note(1))
        _ = log.subscribing()
        #expect(log.onEvent(note(2)) == .applied)
        #expect(log.onEvent(note(2)) == .duplicate)
    }

    @Test func aSnapshotAheadOfTheLogIsAGap() {
        var log = ThreadLog(threadID: tid, afterSeq: 0)
        _ = log.subscribing()
        log.onBaseline(thread(1, 5))
        #expect(log.onCaughtUp(caughtUp(5)) == .gap(expected: 1, got: 5))
    }

    @Test func subscribingFromTheLatestStartsAtTheBaseline() {
        var log = ThreadLog(threadID: tid, afterSeq: nil)
        #expect(log.subscribing() == nil)
        #expect(log.onEvent(note(9)) == .ignored)
        log.onBaseline(thread(4, 9))
        #expect(log.onCaughtUp(caughtUp(9)) == .applied)
        #expect(log.onEvent(note(10)) == .applied)
        #expect(log.lastApplied == 10)
    }

    @Test func deltasAppendAndADeltaWithAGapIsIgnored() {
        var log = live()
        _ = log.onEvent(item(1, "item.started", "it", ""))
        #expect(log.onDelta(delta("it", 0, "Hello")) == .appended)
        #expect(log.onDelta(delta("it", 5, ", wo")) == .appended)
        // 9 held; a delta at 12 leaves a hole.
        #expect(log.onDelta(delta("it", 12, "!!")) == .gap)
        #expect(log.held(itemID: "it", kind: .text)?.text == "Hello, wo")
        #expect(log.onDelta(delta("it", 9, "rld")) == .appended)
        #expect(log.held(itemID: "it", kind: .text)?.text == "Hello, world")
    }

    @Test func aDeltaAtALowerOffsetTruncatesAndAppends() {
        var log = live()
        _ = log.onEvent(item(1, "item.started", "it", ""))
        _ = log.onDelta(delta("it", 0, "Hello, wxyz"))
        #expect(log.onDelta(delta("it", 8, "orld")) == .rewound)
        #expect(log.held(itemID: "it", kind: .text)?.text == "Hello, world")
        // The repair after a welcome: the whole text at offset 0.
        #expect(log.onDelta(delta("it", 0, "Hello, world")) == .rewound)
        #expect(log.held(itemID: "it", kind: .text)?.length == 12)
    }

    @Test func offsetsCountCharactersNotBytes() {
        var log = live()
        _ = log.onDelta(delta("it", 0, "héllo"))
        #expect(log.onDelta(delta("it", 5, "!")) == .appended)
        #expect(log.onDelta(delta("it", 2, "y")) == .rewound)
        #expect(log.held(itemID: "it", kind: .text)?.text == "héy")
    }

    @Test func aDeltaBeforeItemStartedIsKeptAndItemStartedDoesNotClearIt() {
        var log = live()
        #expect(log.onDelta(delta("it", 0, "Hel")) == .appended)
        _ = log.onEvent(item(1, "item.started", "it", ""))
        #expect(log.held(itemID: "it", kind: .text)?.text == "Hel")
        #expect(log.onDelta(delta("it", 3, "lo")) == .appended)
        // A first delta past offset 0 has nothing under it.
        #expect(log.onDelta(delta("other", 4, "x")) == .gap)
    }

    @Test func itemCompletedReplacesAndLaterDeltasAreIgnored() {
        var log = live()
        _ = log.onEvent(item(1, "item.started", "it", ""))
        _ = log.onDelta(delta("it", 0, "Hel"))
        _ = log.onEvent(item(2, "item.completed", "it", "Hello."))
        #expect(log.held(itemID: "it", kind: .text) == nil)
        #expect(log.onDelta(delta("it", 3, "lo")) == .ignored)
    }

    @Test func aSnapshotWithTextOffsetSetsTheHeldText() throws {
        var log = ThreadLog(threadID: tid, afterSeq: 0)
        _ = log.subscribing()
        log.onBaseline(thread(1, 1))
        _ = log.onEvent(
            event(1, "item.started", ["item": ["id": "t1", "kind": "agent_message", "title": "Message", "text": ""]]))
        _ = log.onCaughtUp(caughtUp(1, [("t1", "tail of it", 1000)]))
        let held = try #require(log.held(itemID: "t1", kind: .text))
        #expect(held.base == 1000 && held.length == 1010)
        // Continues from 1010.
        #expect(log.onDelta(delta("t1", 1010, "!")) == .appended)
        #expect(log.onDelta(delta("t1", 1020, "?")) == .gap)
        // Inside the window: cut back to it.
        #expect(log.onDelta(delta("t1", 1004, " end")) == .rewound)
        #expect(log.held(itemID: "t1", kind: .text)?.text == "tail end")
        // Before the window: the delta replaces what is held.
        #expect(log.onDelta(delta("t1", 990, "earlier")) == .rewound)
        let replaced = try #require(log.held(itemID: "t1", kind: .text))
        #expect(replaced.base == 990 && replaced.text == "earlier")
    }

    @Test func deltasBeforeCaughtUpAreIgnored() {
        var log = ThreadLog(threadID: tid, afterSeq: 0)
        _ = log.subscribing()
        #expect(log.onDelta(delta("it", 0, "x")) == .ignored)
        log.onBaseline(thread(1, 0))
        #expect(log.onDelta(delta("it", 0, "x")) == .ignored)
        _ = log.onCaughtUp(caughtUp(0))
        #expect(log.onDelta(delta("it", 0, "x")) == .appended)
    }

    @Test func aStaleThreadPatchIsIgnored() {
        var log = live()
        let kept = [
            log.applyThread(thread(5, 3)), log.applyThread(thread(4, 4)), log.applyThread(thread(5, 4)),
        ]
        #expect(kept == [true, false, false])
        #expect(log.thread?.rev == 5)
        let newer = log.applyThread(thread(6, 4))
        #expect(newer)
        #expect(log.thread?.lastSeq == 4)
    }
}

@Suite("ThreadLog additions")
struct ThreadLogAdditionTests {
    @Test func finalTextGivesTheDeltaKind() {
        #expect(ItemDetail.agentMessage(text: "a").finalText! == (.text, "a"))
        #expect(ItemDetail.reasoning(text: "r").finalText! == (.reasoning, "r"))
        let call = ToolCall(
            tool: "bash", channel: .shell, input: [:], status: .ok, output: ToolOutput(full: "out"))
        #expect(ItemDetail.toolCall(call).finalText! == (.toolOutput, "out"))
        #expect(ItemDetail.unknown(kind: "plan", fields: [:]).finalText == nil)
    }

    @Test func eventsOfUnknownTypesAndUnreadableDataStillAdvanceTheLog() {
        var log = live()
        #expect(log.onEvent(event(1, "plan.updated", ["steps": []])) == .applied)
        #expect(log.onEvent(event(2, "item.completed", ["item": ["id": 5]])) == .applied)
        #expect(log.onEvent(event(3, "turn.started", .null)) == .applied)
        #expect(log.lastApplied == 3)
        guard case .unknown = log.events[0].body else { Issue.record("not unknown"); return }
        guard case .invalid = log.events[1].body else { Issue.record("not invalid"); return }
    }

    @Test func socketCloseGoesIdleAndTheResubscriptionCarriesTheLastApplied() {
        var log = live()
        _ = log.onEvent(note(1))
        log.disconnected()
        #expect(log.phase == .idle)
        // A late event from the dead socket, past a gap, is not a gap.
        #expect(log.onEvent(note(5)) == .ignored)
        #expect(log.subscribeMessage() == .subscribe(Subscribe(threadID: tid, afterSeq: 1)))
        #expect(log.phase == .subscribing)
    }

    @Test func caughtUpRecordsTerminalsAndDesktopAndEventsUpdateThem() {
        var log = ThreadLog(threadID: tid, afterSeq: 0)
        _ = log.subscribing()
        log.onBaseline(Baseline(threadID: tid, thread: thread(1, 0)))
        var snapshot = caughtUp(0)
        snapshot.terminals = [TerminalInfo(terminalID: "agent", title: "agent", owner: .agent, cols: 120, rows: 32)]
        snapshot.desktop = DesktopInfo(running: true, control: .user)
        _ = log.onCaughtUp(snapshot)
        #expect(log.terminals.map(\.terminalID) == ["agent"])
        #expect(log.desktop == DesktopInfo(running: true, control: .user))
        _ = log.onEvent(
            event(
                1, "terminal.opened", ["terminal_id": "u1", "title": "bash", "owner": "user", "cols": 80, "rows": 24]))
        _ = log.onEvent(event(2, "terminal.closed", ["terminal_id": "agent", "exit_code": 0]))
        _ = log.onEvent(event(3, "desktop.state", ["running": false, "control": "agent", "reason": "stopped"]))
        #expect(log.terminals.map(\.terminalID) == ["u1"])
        #expect(log.desktop == DesktopInfo(running: false, control: .agent))
    }

    @Test func aSnapshotDoesNotReopenACompletedItem() {
        var log = ThreadLog(threadID: tid, afterSeq: 0)
        _ = log.subscribing()
        log.onBaseline(thread(1, 2))
        _ = log.onEvent(item(1, "item.started", "a", ""))
        _ = log.onEvent(item(2, "item.completed", "a", "done"))
        _ = log.onCaughtUp(caughtUp(2, [("a", "stale", 0), ("b", "live", 0)]))
        #expect(log.held(itemID: "a", kind: .text) == nil)
        #expect(log.held(itemID: "b", kind: .text)?.text == "live")
        #expect(log.openItemIDs == ["b"])
        #expect(log.heldTexts[HeldKey(itemID: "b", kind: .text)]?.length == 4)
    }

    @Test func threadPatches() {
        var log = live()
        #expect(log.apply(patch: .full(thread(2, 0))) == .applied)
        #expect(log.apply(patch: .full(thread(2, 0))) == .stale)
        var other = thread(9, 0)
        other.id = "00000000-0000-0000-0000-000000000008"
        #expect(log.apply(patch: .full(other)) == .otherThread)
        #expect(log.apply(patch: .deleted(threadID: tid, rev: 3)) == .deleted)
    }

    @Test func seededFromTheStore() {
        let stored = (5...9).map { note(Int64($0)) }
        let seed = ThreadLogSeed(
            lastApplied: 9, lowSeq: 1, thread: thread(3, 9), completedItemIDs: ["old"], events: [note(2)] + stored)
        var log = ThreadLog(threadID: tid, seed: seed)
        // Only the contiguous run ending at lastApplied is held.
        #expect(log.seqs == [5, 6, 7, 8, 9])
        #expect(log.lastApplied == 9 && log.lowSeq == 1 && log.nextBeforeSeq == 1 && !log.hasOlder)
        #expect(log.thread?.rev == 3 && log.phase == .idle)
        #expect(log.subscribing() == 9)
        log.onBaseline(thread(4, 10))
        #expect(log.onEvent(note(10)) == .applied)
        #expect(log.onCaughtUp(caughtUp(10, [("old", "x", 0)])) == .applied)
        #expect(log.held(itemID: "old", kind: .text) == nil)
        #expect(log.onDelta(delta("old", 1, "y")) == .ignored)

        let empty = ThreadLog(threadID: tid, seed: ThreadLogSeed(lastApplied: nil))
        #expect(empty.lastApplied == nil && empty.nextBeforeSeq == nil && !empty.hasOlder)
    }

    @Test func resyncPagesThenResubscribes() {
        var log = live()
        _ = log.onEvent(note(1))
        _ = log.subscribing()
        let plan = log.onResync(Resync(threadID: tid, lastSeq: 4118))
        #expect(plan == ResyncPlan(afterSeq: 1, lastSeq: 4118) && plan.missing == 4117)
        #expect(log.phase == .idle)

        var page = log.applyPage((1...3).map { note(Int64($0)) })
        #expect(page.applied.map(\.seq) == [2, 3] && page.duplicates == 1 && page.gap == nil)
        page = log.applyPage([note(4), note(6), note(7)])
        #expect(page.applied.map(\.seq) == [4] && page.gap == SeqGap(expected: 5, got: 6))
        #expect(log.lastApplied == 4)
        #expect(log.subscribing() == 4)

        var fresh = ThreadLog(threadID: tid, afterSeq: nil)
        #expect(fresh.applyPage([note(1)]).positionUnknown)
        #expect(fresh.applyPage([]).applied.isEmpty)
    }

    @Test func aGapTooLargeStartsAgainFromTheLatest() {
        var log = live()
        _ = log.onEvent(item(1, "item.started", "it", ""))
        _ = log.onDelta(delta("it", 0, "x"))
        log.resetToLatest()
        #expect(log.lastApplied == nil && log.events.isEmpty && log.openItemIDs.isEmpty && log.phase == .idle)
        #expect(log.subscribing() == nil)
        log.onBaseline(thread(9, 500))
        #expect(log.lastApplied == 500)
        #expect(log.nextBeforeSeq == 501 && log.hasOlder)
    }

    @Test func olderPagesArePrepended() {
        // Subscribed from the latest: nothing held, position 100.
        var log = ThreadLog(threadID: tid, afterSeq: nil)
        _ = log.subscribing()
        log.onBaseline(thread(1, 100))
        _ = log.onCaughtUp(caughtUp(100))
        #expect(log.nextBeforeSeq == 101)

        var r = log.prepend((96...100).map { note(Int64($0)) })
        #expect(r.prepended.map(\.seq) == [96, 97, 98, 99, 100] && r.gap == nil && !r.reachedStart)
        #expect(log.lastApplied == 100 && log.nextBeforeSeq == 96)

        // A page that does not end right below the oldest held is refused.
        r = log.prepend((90...94).map { note(Int64($0)) })
        #expect(r.gap == SeqGap(expected: 95, got: 94) && r.prepended.isEmpty)

        // Overlap is dropped; a hole inside the page keeps only the run that touches.
        r = log.prepend([note(90), note(93), note(94), note(95), note(96), note(97)])
        #expect(r.prepended.map(\.seq) == [93, 94, 95])
        #expect(log.seqs == Array(93...100))

        // Live events still append after it.
        #expect(log.onEvent(note(101)) == .applied)

        r = log.prepend((1...92).map { note(Int64($0)) })
        #expect(r.reachedStart && log.seqs.first == 1 && !log.hasOlder)
        #expect(log.prepend([]).reachedStart)
    }

    @Test func prependMarksOlderCompletedItems() {
        var log = ThreadLog(threadID: tid, afterSeq: nil)
        _ = log.subscribing()
        log.onBaseline(thread(1, 2))
        _ = log.prepend([item(1, "item.started", "x", ""), item(2, "item.completed", "x", "done")])
        #expect(log.completedItemIDs == ["x"])
        _ = log.onCaughtUp(caughtUp(2, [("x", "stale", 0)]))
        #expect(log.held(itemID: "x", kind: .text) == nil)
    }

    @Test func droppingEventsFromMemoryKeepsThePosition() {
        var log = live()
        for s in 1...5 { _ = log.onEvent(note(Int64(s))) }
        log.dropEventsFromMemory()
        #expect(log.events.isEmpty && log.lastApplied == 5 && log.lowSeq == 1)
        #expect(log.onEvent(note(6)) == .applied)
    }

    @Test func longStreamsStayExact() {
        var log = live()
        var expected = ""
        var offset: Int64 = 0
        for i in 0..<2000 {
            let piece = i % 3 == 0 ? "🦀é" : "ab"
            #expect(log.onDelta(delta("it", offset, piece)) == .appended)
            expected += piece
            offset += Int64(piece.unicodeScalars.count)
        }
        #expect(log.held(itemID: "it", kind: .text)?.text == expected)
        #expect(log.held(itemID: "it", kind: .text)?.length == offset)
        #expect(log.onDelta(delta("it", 1, "Z")) == .rewound)
        #expect(log.held(itemID: "it", kind: .text)?.text == "🦀Z")
    }

    /// Guarantee 10 of events.md against the plainest reading of it, a list
    /// of scalars, over deltas that continue, repair, repeat, skip ahead and
    /// start before a snapshot's `text_offset`. The pieces join into one
    /// character across deltas (an accent, a skin tone, a flag).
    @Test func anyDeltasLeaveTheTextTheirOffsetsSay() {
        var random = SystemRandomNumberGenerator()
        let pieces = [
            "a", "é", "e", "\u{301}", "👍", "\u{1F3FD}", "\u{1F1EB}", "\u{1F1F7}", "\r", "\n", "", "two words",
        ]
        for round in 0..<200 {
            var log = live()
            var base = Int64.random(in: 0...6, using: &random)
            var text = Array("start".unicodeScalars)
            #expect(log.onCaughtUp(caughtUp(0, [("it", "start", base)])) == .applied)
            for _ in 0..<40 {
                let piece = pieces.randomElement(using: &random)!
                let end = base + Int64(text.count)
                let offset = Bool.random(using: &random) ? end : Int64.random(in: 0...end + 2, using: &random)
                let expected: DeltaOutcome
                if offset > end {
                    expected = .gap
                } else if offset < base {
                    expected = .rewound
                    (base, text) = (offset, Array(piece.unicodeScalars))
                } else {
                    expected = offset < end ? .rewound : .appended
                    text = text.prefix(Int(offset - base)) + Array(piece.unicodeScalars)
                }
                #expect(log.onDelta(delta("it", offset, piece)) == expected)
                let held = log.held(itemID: "it", kind: .text)
                #expect(held.map { Array($0.text.unicodeScalars) } == text, "round \(round)")
                #expect(held?.base == base && held?.length == base + Int64(text.count))
            }
        }
    }
}

// MARK: - Background tasks

private let started = Timestamp(rfc3339: "2026-12-09T10:00:01.204Z")!

private func taskInfo(_ id: String, _ state: TaskState = .running, exitCode: Int? = nil, bytes: Int64 = 0) -> TaskInfo {
    TaskInfo(
        taskID: id, title: "Title \(id)", command: "run \(id)", state: state, exitCode: exitCode, notify: true,
        startedAt: started, endedAt: state == .running ? nil : Timestamp(rfc3339: "2026-12-09T10:00:06.204Z"),
        outputBytes: bytes)
}

private func taskStarted(_ seq: Int64, _ id: String, item: String? = nil) -> Event {
    var data: [String: JSONValue] = [
        "task_id": .string(id), "title": .string("Title \(id)"), "command": "npm test", "notify": true,
    ]
    if let item { data["item_id"] = .string(item) }
    return event(seq, "task.started", .object(data))
}

private func taskEnded(
    _ seq: Int64, _ id: String, _ status: String, exitCode: Int? = nil, by: String? = nil, ms: Int64 = 5000
) -> Event {
    var data: [String: JSONValue] = ["task_id": .string(id), "status": .string(status), "duration_ms": .int(ms)]
    if let exitCode { data["exit_code"] = .int(Int64(exitCode)) }
    if let by { data["stopped_by"] = .string(by) }
    return event(seq, "task.ended", .object(data))
}

private func caughtUp(_ seq: Int64, tasks: [TaskInfo]) -> CaughtUp {
    var c = caughtUp(seq)
    c.tasks = tasks
    return c
}

/// A log live at `seq` with `tasks` as the snapshot's.
private func live(at seq: Int64, tasks: [TaskInfo]) -> ThreadLog {
    var log = ThreadLog(threadID: tid, afterSeq: seq)
    _ = log.subscribing()
    log.onBaseline(thread(1, seq))
    #expect(log.onCaughtUp(caughtUp(seq, tasks: tasks)) == .applied)
    return log
}

@Suite("Background tasks")
struct BackgroundTaskTests {
    @Test func seededFromTheSnapshotThenEventsApply() {
        var log = live(at: 10, tasks: [taskInfo("old", .exited, exitCode: 0, bytes: 9), taskInfo("dev", bytes: 512)])
        #expect(log.tasks.map(\.id) == ["old", "dev"])
        #expect(log.task(id: "dev")?.info.outputBytes == 512 && log.task(id: "dev")?.isRunning == true)
        #expect(log.task(id: "old")?.durationMs == 5000)

        _ = log.onEvent(taskStarted(11, "t", item: "toolu_1"))
        let t = try! #require(log.task(id: "t"))
        #expect(t.isRunning && t.itemID == "toolu_1" && t.info.title == "Title t" && t.info.notify)
        #expect(t.info.startedAt == ts && t.info.outputBytes == 0 && t.durationMs == nil && t.end == nil)
        #expect(log.tasks.map(\.id) == ["old", "dev", "t"])

        _ = log.onEvent(taskEnded(12, "t", "exited", exitCode: 1, ms: 223_706))
        let ended = try! #require(log.task(id: "t"))
        #expect(ended.info.state == .exited && ended.info.exitCode == 1 && ended.info.endedAt == ts)
        #expect(ended.durationMs == 223_706 && ended.stoppedBy == nil)

        _ = log.onEvent(taskEnded(13, "dev", "stopped", by: "user", ms: 60_000))
        #expect(log.task(id: "dev")?.info.state == .stopped && log.task(id: "dev")?.stoppedBy == .user)
        #expect(log.task(id: "dev")?.info.outputBytes == 512, "a report's facts stay")
    }

    @Test func aSecondEndIsIgnored() {
        var log = live(at: 0, tasks: [])
        _ = log.onEvent(taskStarted(1, "t"))
        _ = log.onEvent(taskEnded(2, "t", "stopped", by: "agent", ms: 20))
        _ = log.onEvent(taskEnded(3, "t", "lost", ms: 0))
        #expect(log.task(id: "t")?.info.state == .stopped && log.task(id: "t")?.stoppedBy == .agent)
        #expect(log.task(id: "t")?.durationMs == 20)

        // A snapshot that lists it ended has had its end: one after it is a second.
        var seeded = live(at: 5, tasks: [taskInfo("s", .timedOut)])
        _ = seeded.onEvent(taskEnded(6, "s", "lost", ms: 0))
        #expect(seeded.task(id: "s")?.info.state == .timedOut && seeded.task(id: "s")?.end == nil)
    }

    @Test func aStartWithNoEndThatIsNotListedIsOver() {
        // The start is in the log, but the snapshot after it does not list
        // the task: its machine is gone, and its end will never come.
        var log = ThreadLog(threadID: tid, afterSeq: 0)
        _ = log.subscribing()
        log.onBaseline(thread(1, 1))
        _ = log.onEvent(taskStarted(1, "gone"))
        #expect(log.task(id: "gone")?.isRunning == true)
        _ = log.onCaughtUp(caughtUp(1, tasks: []))
        #expect(log.tasks.isEmpty && log.task(id: "gone") == nil)
        // An end for a task not listed changes nothing.
        _ = log.onEvent(taskEnded(2, "gone", "lost", ms: 0))
        #expect(log.tasks.isEmpty)
    }

    @Test func aFreshListKeepsWhatOnlyEventsSaid() {
        var log = live(at: 0, tasks: [])
        _ = log.onEvent(taskStarted(1, "a", item: "toolu_a"))
        _ = log.onEvent(taskStarted(2, "b", item: "toolu_b"))
        _ = log.onEvent(taskEnded(3, "b", "stopped", by: "user", ms: 3200))
        _ = log.onEvent(taskStarted(4, "gone"))

        log.replaceTasks([taskInfo("a", bytes: 4096), taskInfo("b", .stopped, bytes: 77)], askedAfter: 4)
        #expect(log.tasks.map(\.id) == ["a", "b"], "not listed: over")
        #expect(log.task(id: "a")?.itemID == "toolu_a" && log.task(id: "a")?.info.outputBytes == 4096)
        #expect(log.task(id: "b")?.itemID == "toolu_b" && log.task(id: "b")?.stoppedBy == .user)
        #expect(log.task(id: "b")?.durationMs == 3200 && log.task(id: "b")?.info.outputBytes == 77)

        // A task whose end was seen never runs again, whatever a report says.
        log.replaceTasks([taskInfo("a"), taskInfo("b")], askedAfter: 4)
        #expect(log.task(id: "b")?.info.state == .stopped)
        #expect(log.task(id: "b")?.info.endedAt == taskInfo("b", .stopped).endedAt)
        // Nor does a second end arrive through a report.
        _ = log.onEvent(taskEnded(5, "b", "lost", ms: 0))
        #expect(log.task(id: "b")?.info.state == .stopped)
    }

    @Test func eventsWhileTheListWasAskedForApplyOnTopOfIt() {
        var log = live(at: 0, tasks: [])
        _ = log.onEvent(taskStarted(1, "a"))
        let asked = log.lastApplied
        // While the request is out: a starts' end, and a new task.
        _ = log.onEvent(taskEnded(2, "a", "exited", exitCode: 0, ms: 900))
        _ = log.onEvent(taskStarted(3, "new", item: "toolu_n"))
        // The answer was read before either.
        log.replaceTasks([taskInfo("a", bytes: 10)], askedAfter: asked)
        #expect(log.tasks.map(\.id) == ["a", "new"])
        #expect(log.task(id: "a")?.info.state == .exited && log.task(id: "a")?.info.outputBytes == 10)
        #expect(log.task(id: "new")?.isRunning == true && log.task(id: "new")?.itemID == "toolu_n")
    }

    @Test func aStopAnswerThenItsEvent() {
        var log = live(at: 0, tasks: [])
        _ = log.onEvent(taskStarted(1, "dev"))
        // The stop's answer comes first; the event that says who stopped it next.
        log.updateTask(taskInfo("dev", .stopped, bytes: 100))
        #expect(log.task(id: "dev")?.info.state == .stopped && log.task(id: "dev")?.stoppedBy == nil)
        _ = log.onEvent(taskEnded(2, "dev", "stopped", by: "user", ms: 3200))
        let dev = try! #require(log.task(id: "dev"))
        #expect(dev.stoppedBy == .user && dev.durationMs == 3200 && dev.info.outputBytes == 100)
        #expect(dev.info.endedAt == taskInfo("dev", .stopped).endedAt, "the report's end time stays")
        // A stop answer for a task not held adds it.
        log.updateTask(taskInfo("other", .exited))
        #expect(log.tasks.map(\.id) == ["dev", "other"])
    }

    @Test func eventsInHistoryWithoutASnapshot() {
        // Seeded from the store: the events build the list, before any caught_up.
        let seed = ThreadLogSeed(
            lastApplied: 4,
            events: [
                taskStarted(1, "a", item: "toolu_a"), taskStarted(2, "b"),
                taskEnded(3, "a", "timed_out", ms: 3_600_000),
                note(4),
            ])
        let log = ThreadLog(threadID: tid, seed: seed)
        #expect(log.tasks.map(\.id) == ["a", "b"])
        #expect(log.task(id: "a")?.info.state == .timedOut && log.task(id: "a")?.itemID == "toolu_a")
        #expect(log.task(id: "b")?.isRunning == true)

        // Subscribed from the latest: the snapshot lists the tasks, and an
        // older page fills in what started them and how they ended.
        var latest = ThreadLog(threadID: tid, afterSeq: nil)
        _ = latest.subscribing()
        latest.onBaseline(thread(1, 4))
        _ = latest.onCaughtUp(caughtUp(4, tasks: [taskInfo("a", .timedOut), taskInfo("b")]))
        #expect(latest.task(id: "a")?.end == nil && latest.task(id: "a")?.itemID == nil)
        _ = latest.prepend(seed.events)
        #expect(latest.task(id: "a")?.itemID == "toolu_a" && latest.task(id: "a")?.durationMs == 3_600_000)
        #expect(latest.task(id: "b")?.isRunning == true && latest.task(id: "b")?.end == nil)
        _ = latest.onEvent(taskEnded(5, "a", "lost", ms: 0))
        #expect(latest.task(id: "a")?.info.state == .timedOut, "a second end")

        latest.resetToLatest()
        #expect(latest.tasks.isEmpty)
    }
}
