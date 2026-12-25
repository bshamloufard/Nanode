import Foundation
import NanodeProto
import Testing

@testable import NanodeSync

// The timeline reducer (docs/history/specs/ios-b-timeline.md): a scripted
// conversation built from fixture events and hand-written ones.

private let fixtures = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
    .appendingPathComponent("../../../../crates/nanode-proto/fixtures/events").standardizedFileURL

private let tl: UUIDString = "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01"
private let turn1: UUIDString = "0193a6c4-0000-7000-8000-000000000001"
private let turn2: UUIDString = "0193a6c4-0000-7000-8000-000000000002"
private let turn3: UUIDString = "0193a6c4-0000-7000-8000-000000000003"
private let pushApproval: UUIDString = "0193a6c5-0f00-7a1b-9c2d-4e5f6a7b8c01"
private let deployApproval: UUIDString = "0193a6c5-0f00-7a1b-9c2d-4e5f6a7b8c02"

/// The `data` of a fixture event.
private func fixtureData(_ name: String) throws -> JSONValue {
    let data = try Data(contentsOf: fixtures.appendingPathComponent("\(name).json"))
    return try JSONValue(data: data)["data"] ?? .emptyObject
}

/// Builds a thread's log, numbering events from 1.
private struct Script {
    var events: [Event] = []

    @discardableResult
    mutating func add(_ type: String, _ turn: UUIDString? = nil, _ data: JSONValue) -> Int64 {
        let seq = Int64(events.count + 1)
        events.append(
            Event(
                threadID: tl, seq: seq, ts: Timestamp(millisecondsSince1970: 1_764_720_000_000 + seq * 1000),
                type: type, turnID: turn, data: data))
        return seq
    }

    @discardableResult
    mutating func fixture(_ name: String, _ type: String, _ turn: UUIDString? = nil) throws -> Int64 {
        add(type, turn, try fixtureData(name))
    }

    mutating func message(_ id: String, _ text: String, mode: String = "queue") -> Int64 {
        add("message.user", nil, ["client_msg_id": .string(id), "text": .string(text), "mode": .string(mode)])
    }

    mutating func item(_ type: String, _ turn: UUIDString, _ id: String, kind: String, text: String) {
        add(type, turn, ["item": ["id": .string(id), "kind": .string(kind), "title": "T", "text": .string(text)]])
    }
}

/// The conversation every test reads, and the `seq`s worth naming.
private struct Conversation {
    var events: [Event]
    var m1: Int64, m2: Int64, m3: Int64, m4: Int64, m5: Int64, ci: Int64, plan: Int64

    static func make() throws -> Conversation {
        var s = Script()
        try s.fixture("thread.created__with_repo", "thread.created")
        let m1 = s.message("m1", "Fix the login test.")
        try s.fixture("thread.state__waking", "thread.state")
        try s.fixture("thread.state__active", "thread.state")
        s.add("turn.started", turn1, ["trigger": "user", "input_seqs": [.int(m1)]])
        s.item("item.started", turn1, "r1", kind: "reasoning", text: "")
        s.item("item.completed", turn1, "r1", kind: "reasoning", text: "A race.")
        try s.fixture("item.started__tool_call_shell", "item.started", turn1)
        let m2 = s.message("m2", "Look at retry.ts", mode: "steer")
        s.add("input.consumed", turn1, ["input_seq": .int(m2)])
        try s.fixture("item.completed__tool_call_shell", "item.completed", turn1)
        try s.fixture("approval.requested__push_default_branch", "approval.requested", turn1)
        try s.fixture("approval.resolved__approved_user", "approval.resolved")
        try s.fixture("git.pushed__approved", "git.pushed")
        try s.fixture("approval.requested__deploy", "approval.requested", turn1)
        try s.fixture("artifact.created__video", "artifact.created")
        s.item("item.started", turn1, "a1", kind: "agent_message", text: "")
        s.item("item.completed", turn1, "a1", kind: "agent_message", text: "Fixed.")
        try s.fixture("context.compacted", "context.compacted", turn1)
        try s.fixture("turn.completed__completed", "turn.completed", turn1)
        let m3 = s.message("m3", "Never mind")
        s.add("input.cancelled", nil, ["input_seqs": [.int(m3)], "reason": "user"])
        let ci = try s.fixture("trigger.received__github_ci", "trigger.received")
        s.add("turn.started", turn2, ["trigger": "trigger", "input_seqs": [.int(ci)]])
        s.item("item.started", turn2, "a2", kind: "agent_message", text: "")
        let plan = s.add(
            "item.started", turn2, ["item": ["id": "plan_3", "kind": "plan", "title": "Plan", "steps": []]])
        try s.fixture("item.completed__unknown_kind", "item.completed", turn2)
        try s.fixture("notice__model_retry", "notice", turn2)
        s.add("plan.updated", turn2, ["steps": []])
        s.add("input.consumed", turn2, ["no_input_seq": true])  // known type, unreadable data
        try s.fixture("terminal.opened__user", "terminal.opened")
        try s.fixture("terminal.opened__agent", "terminal.opened")
        try s.fixture("terminal.closed__exit", "terminal.closed")
        try s.fixture("desktop.state__started", "desktop.state")
        try s.fixture("turn.completed__failed_daemon_lost", "turn.completed", turn2)
        try s.fixture("thread.restored", "thread.restored")
        try s.fixture("capsule.written", "capsule.written")
        try s.fixture("notice__ci_trigger_limit", "notice")
        let m4 = s.message("m4", "Try again")
        s.add("turn.started", turn3, ["trigger": "user", "input_seqs": [.int(m4)]])
        let m5 = s.message("m5", "And add a test")
        s.item("item.started", turn3, "a3", kind: "agent_message", text: "")
        s.item("item.started", turn3, "t3", kind: "reasoning", text: "")
        return Conversation(events: s.events, m1: m1, m2: m2, m3: m3, m4: m4, m5: m5, ci: ci, plan: plan)
    }
}

@Suite("Timeline")
struct TimelineTests {
    @Test func everyEntryAndFate() throws {
        let c = try Conversation.make()
        let t = ThreadTimeline(events: c.events)

        // Header and bounds.
        #expect(t.header?.title == "Fix flaky login test" && t.header?.repo?.baseBranch == "main")
        #expect(t.lowSeq == 1 && t.highSeq == Int64(c.events.count) && t.reachesStart)

        // Fates, by query and on the rows.
        #expect(t.fate(ofInputSeq: c.m1) == .startedTurn(turnID: turn1))
        #expect(t.fate(ofInputSeq: c.m2) == .consumed(turnID: turn1))
        #expect(t.fate(ofInputSeq: c.m3) == .cancelled(.user))
        #expect(t.fate(ofInputSeq: c.ci) == .startedTurn(turnID: turn2))
        #expect(t.fate(ofInputSeq: c.m4) == .startedTurn(turnID: turn3))
        #expect(t.fate(ofInputSeq: c.m5) == .queued)
        #expect(t.inputEntry(seq: c.m2)?.fate == .consumed(turnID: turn1))
        guard case .userMessage(let m2, _) = t.inputEntry(seq: c.m2)?.kind else { Issue.record("no m2"); return }
        #expect(m2.mode == .steer)
        // Sent mid-turn, it was heard at the event that took it. One sent
        // between turns is heard where it stands; one still waiting, nowhere.
        #expect(t.inputEntry(seq: c.m2)?.heardSeq == c.m2 + 1)
        #expect([c.m1, c.m3, c.ci, c.m4, c.m5].allSatisfy { t.inputEntry(seq: $0)?.heardSeq == nil })
        let trigger = try #require(t.inputEntry(seq: c.ci))
        guard case .trigger(let ci, .startedTurn) = trigger.kind else { Issue.record("no trigger"); return }
        #expect(ci.source == .githubCI)
        #expect(trigger.runURL?.hasPrefix("https://github.com/acme/web/actions/runs/") == true)

        // Items: completed, interrupted, open, unknown kind.
        #expect(t.itemEntry(id: "r1")?.item?.state == .completed)
        guard case .reasoning(let thought) = t.itemEntry(id: "r1")?.item?.item.detail else {
            Issue.record("r1")
            return
        }
        #expect(thought == "A race.")
        let tool = try #require(t.itemEntry(id: "toolu_01FzK8w2")?.item)
        #expect(
            tool.state == .completed && tool.deltaKind == .toolOutput && tool.startedAt != nil
                && tool.completedAt != nil)
        guard case .toolCall(let call) = tool.item.detail else { Issue.record("tool"); return }
        #expect(call.status == .ok && call.output != nil)
        #expect(t.itemEntry(id: "a2")?.item?.state == .interrupted)
        let plan = try #require(t.itemEntry(id: "plan_3"))
        #expect(
            plan.seq == c.plan && plan.item?.state == .completed && plan.item?.item.title == "Plan: 2 of 3 steps done")
        #expect(t.itemEntry(id: "a3")?.item?.state == .open)
        #expect(
            t.openItems == [
                TimelineOpenItem(itemID: "a3", deltaKinds: [.text]),
                TimelineOpenItem(itemID: "t3", deltaKinds: [.reasoning]),
            ])

        // Approvals, the push that one let through, and the pending one.
        guard case .approval(let push, let resolution?) = t.approvalEntry(id: pushApproval)?.kind else {
            Issue.record("push approval")
            return
        }
        #expect(
            push.kind == .pushDefaultBranch && resolution.resolved.decision == .approved
                && resolution.resolved.by == .user)
        guard case .approval(_, nil) = t.approvalEntry(id: deployApproval)?.kind else { Issue.record("deploy"); return }
        #expect(t.pendingApprovals.map(\.approvalID) == [deployApproval])
        let pushed = try #require(t.entries.first { if case .gitPushed = $0.kind { true } else { false } })
        guard case .gitPushed(let g) = pushed.kind else { return }
        #expect(g.approvalID.flatMap { t.approval(id: $0) }?.kind == .pushDefaultBranch)

        // Summary.
        #expect(t.artifacts.map(\.kind) == [.video])
        #expect(t.openTurn?.id == turn3 && t.openTurn?.inputSeqs == [c.m4] && t.openTurn?.trigger == .user)
        #expect(t.lastTurnEnd?.turnID == turn2 && t.lastTurnEnd?.outcome == .failed)
        #expect(t.lastTurnEnd?.completed.error?.code == .daemonLost)
        #expect(t.terminals.map(\.terminalID) == ["agent"])  // t_2 opened, agent opened, t_2 closed
        #expect(t.desktop?.running == true)
        #expect(t.lastThreadState?.state == .active)
        #expect(t.lastNotice(code: .ciTriggerLimit)?.notice.level == .warning)
        #expect(t.lastNotice(code: .modelRetry) != nil && t.lastNotice(code: .unavailable) == nil)

        // One row per event or item; nothing for the hidden and unknown types.
        let kinds = t.entries.map { entry -> String in
            switch entry.kind {
            case .userMessage: "message"
            case .trigger: "trigger"
            case .item: "item"
            case .approval: "approval"
            case .artifact: "artifact"
            case .notice: "notice"
            case .gitPushed: "pushed"
            case .threadState: "state"
            case .restored: "restored"
            case .turnEnded: "ended"
            case .taskStarted: "task started"
            case .taskEnded: "task ended"
            case .threadSpawned: "spawned"
            case .compacted: "compacted"
            }
        }
        #expect(
            kinds == [
                "message", "state", "state", "item", "item", "message", "approval", "pushed", "approval", "artifact",
                "item", "compacted", "ended", "message", "trigger", "item", "item", "notice", "ended", "restored",
                "notice", "message",
                "message", "item", "item",
            ])
        #expect(Set(t.entries.map(\.id)).count == t.entries.count, "ids are unique")
        #expect(t.entries.map(\.seq) == t.entries.map(\.seq).sorted(), "rows in log order")
        #expect(t.entries.first { $0.item != nil }?.id == "item:r1")
        #expect(t.approvalEntry(id: pushApproval)?.id == "approval:\(pushApproval)")
        #expect(t.inputEntry(seq: c.m1)?.id == "event:\(c.m1)")
    }

    @Test func threeBuildOrdersAreEqual() throws {
        let events = try Conversation.make().events
        let atOnce = ThreadTimeline(events: events)

        var oneByOne = ThreadTimeline()
        for e in events { oneByOne.apply(e) }
        #expect(oneByOne == atOnce)

        // Every split point: newest part first, the older part put in front.
        for split in 0...events.count {
            var halves = ThreadTimeline(events: Array(events[split...]))
            halves.prepend(Array(events[..<split]))
            #expect(halves == atOnce, "split at \(split)")
        }

        // Paged backwards five at a time, then live events on top.
        let live = 30
        var paged = ThreadTimeline(events: Array(events[(live - 5)..<live]))
        var low = live - 5
        while low > 0 {
            paged.prepend(Array(events[max(0, low - 5)..<low]))
            low = max(0, low - 5)
        }
        paged.apply(contentsOf: Array(events[live...]))
        #expect(paged == atOnce)

        // Repeats and pages that overlap change nothing.
        var again = atOnce
        again.apply(events[3])
        again.prepend(Array(events[0..<10]))
        #expect(again == atOnce)
    }

    @Test func aTurnClosedByTheControlPlaneInterruptsItsOpenItems() throws {
        var s = Script()
        s.add("turn.started", turn1, ["trigger": "user", "input_seqs": []])
        s.item("item.started", turn1, "a", kind: "agent_message", text: "")
        s.item("item.started", turn1, "b", kind: "reasoning", text: "")
        s.item("item.completed", turn1, "b", kind: "reasoning", text: "done")
        s.add("turn.completed", turn1, try fixtureData("turn.completed__failed_daemon_restarted"))
        let t = ThreadTimeline(events: s.events)
        #expect(t.itemEntry(id: "a")?.item?.state == .interrupted)
        #expect(t.itemEntry(id: "b")?.item?.state == .completed)
        #expect(t.openItems.isEmpty && t.openTurn == nil)
        #expect(t.lastTurnEnd?.outcome == .failed)

        // The open item's start in an older page, its turn's end in the newer one.
        var split = ThreadTimeline(events: Array(s.events[3...]))
        #expect(split.itemEntry(id: "a") == nil && split.openTurn == nil)
        split.prepend(Array(s.events[..<3]))
        #expect(split == t)
    }

    @Test func aTurnWhoseStartIsNotHeldIsKnownFromWhatNamesIt() throws {
        var s = Script()
        s.add("turn.started", turn1, ["trigger": "user", "input_seqs": []])
        s.item("item.started", turn1, "a", kind: "reasoning", text: "")
        s.item("item.completed", turn1, "a", kind: "reasoning", text: "done")
        let m = s.message("m", "And the docs.")
        let all = ThreadTimeline(events: s.events)

        // Between two steps no item is open, and the turn still is.
        var page = ThreadTimeline(events: Array(s.events[2...]))
        #expect(page.openItems.isEmpty && page.openTurn?.id == turn1)
        // When it began is not known, only that all of this came after.
        #expect(page.openTurn?.startedAt == nil && page.openTurn?.seq == 2)
        page.prepend(Array(s.events[..<2]))
        #expect(page == all)
        #expect(page.openTurn?.startedAt != nil && page.openTurn?.seq == 1)

        // A message sent meanwhile was sent in the turn.
        s.add("input.consumed", turn1, ["input_seq": .int(m)])
        let heard = ThreadTimeline(events: Array(s.events[2...]))
        #expect(heard.inputEntry(seq: m)?.heardSeq == 5)

        // It ends like any other. What the service adds to it later names
        // it and does not open it.
        s.add("turn.completed", turn1, try fixtureData("turn.completed__failed_daemon_restarted"))
        try s.fixture("artifact.created__video", "artifact.created", turn1)
        #expect(ThreadTimeline(events: Array(s.events[2...])).openTurn == nil)
    }

    @Test func approvalsRequestedResolvedPendingAndOrphaned() throws {
        var s = Script()
        try s.fixture("approval.requested__push_default_branch", "approval.requested", turn1)
        try s.fixture("approval.requested__deploy", "approval.requested", turn1)
        try s.fixture("approval.resolved__approved_user", "approval.resolved")
        try s.fixture("approval.requested__spend", "approval.requested", turn1)

        let full = ThreadTimeline(events: s.events)
        #expect(full.pendingApprovals.map(\.approvalID) == [deployApproval, "0193a6c5-0f00-7a1b-9c2d-4e5f6a7b8c03"])

        // Resolved with its request not held: nothing until the request arrives.
        var orphan = ThreadTimeline(events: Array(s.events[2...]))
        #expect(orphan.approvalEntry(id: pushApproval) == nil)
        #expect(orphan.entries.count == 1 && orphan.pendingApprovals.count == 1)
        orphan.prepend(Array(s.events[..<2]))
        #expect(orphan == full)
        guard case .approval(_, let r?) = orphan.approvalEntry(id: pushApproval)?.kind else {
            Issue.record("not joined")
            return
        }
        #expect(r.seq == 3)

        // A second resolution of the same approval is ignored.
        var twice = full
        twice.apply(
            Event(
                threadID: tl, seq: 5, ts: Timestamp(millisecondsSince1970: 0), type: "approval.resolved",
                data: ["approval_id": .string(pushApproval.rawValue), "decision": "denied", "by": "user"]))
        guard case .approval(_, let first?) = twice.approvalEntry(id: pushApproval)?.kind else { return }
        #expect(first.resolved.decision == .approved)
    }

    @Test func fatesArriveBeforeTheirInputsInAnOlderPage() throws {
        var s = Script()
        let m = s.message("m", "hi")
        s.add("turn.started", turn1, ["trigger": "user", "input_seqs": [.int(m)]])
        var t = ThreadTimeline(events: [s.events[1]])
        #expect(t.fate(ofInputSeq: m) == .startedTurn(turnID: turn1) && t.inputEntry(seq: m) == nil)
        #expect(t.openTurn?.id == turn1)
        t.prepend([s.events[0]])
        #expect(t.inputEntry(seq: m)?.fate == .startedTurn(turnID: turn1))
        #expect(t == ThreadTimeline(events: s.events))
    }

    @Test func anItemWhoseStartIsNotHeld() throws {
        var s = Script()
        s.item("item.started", turn1, "x", kind: "agent_message", text: "")
        s.item("item.completed", turn1, "x", kind: "agent_message", text: "whole")
        var t = ThreadTimeline(events: [s.events[1]])
        let row = try #require(t.itemEntry(id: "x"))
        #expect(row.seq == 2 && row.item?.state == .completed && row.item?.startedAt == nil)
        t.prepend([s.events[0]])
        #expect(t.itemEntry(id: "x")?.seq == 1 && t.itemEntry(id: "x")?.item?.startedAt != nil)
        #expect(t.entries.count == 1)
    }

    @Test func unknownTypesAndKindsAddNothingBroken() throws {
        var t = ThreadTimeline()
        t.apply(
            Event(threadID: tl, seq: 1, ts: Timestamp(millisecondsSince1970: 0), type: "plan.updated", data: ["a": 1]))
        t.apply(
            Event(
                threadID: tl, seq: 2, ts: Timestamp(millisecondsSince1970: 0), type: "item.completed", data: ["item": 3]
            ))
        t.apply(Event(threadID: tl, seq: 3, ts: Timestamp(millisecondsSince1970: 0), type: "notice", data: .null))
        #expect(t.entries.isEmpty && t.highSeq == 3 && t.lowSeq == 1)
        t.apply(
            Event(
                threadID: tl, seq: 4, ts: Timestamp(millisecondsSince1970: 0), type: "item.started",
                data: ["item": ["id": "z", "kind": "hologram", "title": "Projecting", "beam": true]]))
        let row = try #require(t.itemEntry(id: "z")?.item)
        #expect(row.item.title == "Projecting" && row.deltaKind == nil && row.state == .open)
        #expect(t.openItems == [TimelineOpenItem(itemID: "z", deltaKinds: [])])
    }

    @Test func turnEndOutcomes() throws {
        for (name, outcome) in [
            ("turn.completed__completed", TurnEnd.Outcome.done), ("turn.completed__aborted_user", .stopped),
            ("turn.completed__failed_rate_limited", .failed),
        ] {
            var s = Script()
            s.add("turn.started", turn1, ["trigger": "user", "input_seqs": []])
            s.add("turn.completed", turn1, try fixtureData(name))
            let t = ThreadTimeline(events: s.events)
            #expect(t.lastTurnEnd?.outcome == outcome, "\(name)")
            #expect(t.openTurn == nil)
        }
        var s = Script()
        s.add("turn.completed", turn1, ["status": "paused", "duration_ms": 1])
        #expect(ThreadTimeline(events: s.events).lastTurnEnd?.outcome == .other)
    }

    @Test func backgroundTasksAndStartedThreads() throws {
        var s = Script()
        s.add("turn.started", turn1, ["trigger": "user", "input_seqs": []])
        let start = try s.fixture("task.started", "task.started", turn1)  // task_1, from a tool call
        let quiet = try s.fixture("task.started__no_item", "task.started")  // task_2
        let spawned = try s.fixture("thread.spawned", "thread.spawned", turn1)
        try s.fixture("turn.completed__completed", "turn.completed", turn1)
        let failed = try s.fixture("task.ended__exited", "task.ended")  // task_1, exit 1
        let stopped = try s.fixture("task.ended__stopped_agent", "task.ended", turn1)  // task_2
        s.add("task.ended", nil, ["task_id": "task_2", "status": "lost", "duration_ms": 0])  // a second end
        let lost = try s.fixture("task.ended__lost", "task.ended")  // task_5, never started here
        try s.fixture("trigger.received__thread", "trigger.received")

        let t = ThreadTimeline(events: s.events)
        let rows = t.entries.filter {
            switch $0.kind {
            case .taskStarted, .taskEnded, .threadSpawned: true
            default: false
            }
        }
        #expect(rows.map(\.seq) == [start, quiet, spawned, failed, stopped, lost], "no row for the second end")
        guard case .taskStarted(let first) = rows[0].kind else { Issue.record("not a start"); return }
        #expect(first.taskID == "task_1" && first.itemID == "toolu_01TaskStart")
        guard case .taskStarted(let server) = rows[1].kind else { Issue.record("not a start"); return }
        #expect(server.itemID == nil && rows[1].turnID == nil)
        guard case .threadSpawned(let child) = rows[2].kind else { Issue.record("not spawned"); return }
        #expect(child.title == "Upgrade the date library" && child.itemID == "toolu_01StartThread")
        guard case .taskEnded(let end, let started?) = rows[3].kind else { Issue.record("not joined"); return }
        #expect(end.status == .exited && end.exitCode == 1 && started.title == "Test suite")
        guard case .taskEnded(let agentStop, let devServer?) = rows[4].kind else { Issue.record("not joined"); return }
        #expect(agentStop.stoppedBy == .agent && devServer.title == "Dev server")
        guard case .taskEnded(let gone, nil) = rows[5].kind else { Issue.record("joined to nothing"); return }
        #expect(gone.status == .lost)
        #expect(Set(t.entries.map(\.id)).count == t.entries.count)
        // A trigger from another thread is an input like any other.
        guard case .trigger(let trigger, _) = t.entries.last?.kind else { Issue.record("no trigger"); return }
        #expect(trigger.source == .thread)

        // The ends in the newest page, their starts in an older one not
        // loaded: the rows are there, unjoined, until it is.
        let split = s.events.firstIndex { $0.seq == failed }!
        var history = ThreadTimeline(events: Array(s.events[split...]))
        guard case .taskEnded(_, nil) = history.entries.first?.kind else {
            Issue.record("joined without a start")
            return
        }
        #expect(history.entries.filter { if case .taskEnded = $0.kind { true } else { false } }.count == 3)
        history.prepend(Array(s.events[..<split]))
        #expect(history == t)
    }

    @Test func subagentCallsKeepTheirAgent() throws {
        // A subagent's calls arrive between the main agent's, each naming the
        // `run_subagent` item that owns it.
        var s = Script()
        s.add("turn.started", turn1, ["trigger": "user", "input_seqs": []])
        try s.fixture("item.completed__tool_call_shell", "item.completed", turn1)
        try s.fixture("item.completed__tool_call_subagent_child", "item.completed", turn1)
        s.item("item.completed", turn1, "a1", kind: "agent_message", text: "Looking.")
        try s.fixture("item.completed__tool_call_agent", "item.completed", turn1)
        let t = ThreadTimeline(events: s.events)
        func call(_ id: String) -> ToolCall? {
            if case .toolCall(let c) = t.itemEntry(id: id)?.item?.item.detail { c } else { nil }
        }
        #expect(call("toolu_01FzK8w2")?.agentID == nil)
        #expect(call("toolu_01ChildGrep")?.agentID == "toolu_01Subagent")
        #expect(call("toolu_01Subagent")?.channel == .agent && call("toolu_01Subagent")?.agentID == nil)
        #expect(
            t.entries.compactMap(\.item?.item.id) == ["toolu_01FzK8w2", "toolu_01ChildGrep", "a1", "toolu_01Subagent"])
    }

    @Test func applyStaysFastOnALongThread() {
        var t = ThreadTimeline()
        let start = ContinuousClock.now
        var seq: Int64 = 0
        func next(_ type: String, _ data: JSONValue) -> Event {
            seq += 1
            return Event(
                threadID: tl, seq: seq, ts: Timestamp(millisecondsSince1970: seq), type: type, turnID: turn1, data: data
            )
        }
        for i in 0..<3000 {
            let id = JSONValue.string("i\(i)")
            t.apply(next("item.started", ["item": ["id": id, "kind": "agent_message", "title": "M", "text": ""]]))
            t.apply(next("item.completed", ["item": ["id": id, "kind": "agent_message", "title": "M", "text": "x"]]))
        }
        #expect(t.entries.count == 3000 && t.openItems.isEmpty)
        #expect(ContinuousClock.now - start < .seconds(10))
    }
}
