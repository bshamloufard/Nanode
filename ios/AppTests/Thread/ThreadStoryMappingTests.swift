import Foundation
import NanodeProto
import NanodeSync
import Testing

// How a thread's log becomes the page: runs of work, what is being done
// now, and the points in between. Each from a log of real events.

private func screen(_ log: Log, after seconds: TimeInterval = 0, streaming: [String: [DeltaKind: String]] = [:])
    -> ThreadScreenState
{
    ThreadMapper.screen(log.inputs(streaming: streaming), now: log.now.addingTimeInterval(seconds))
}

private extension ThreadScreenState {
    var kinds: [String] { entries.map { String($0.id.prefix { $0 != ":" }) } }
    var works: [WorkState] { entries.compactMap { if case .work(let s) = $0 { s } else { nil } } }
    var landmarks: [LandmarkKind] { entries.compactMap { if case .landmark(let s) = $0 { s.kind } else { nil } } }
    var doingID: String? { if case .part(let part)? = status?.doing { part.id } else { nil } }
}

@Suite("Work between two things the agent says")
struct WorkRunTests {
    @Test func thoughtsAndCallsShareOneRunInTheirOrder() throws {
        var log = Log()
        try log.startTurn()
        try log.think("r1", "First.")
        try log.run(.shell("c1", "ls"))
        try log.think("r2", "Then.")
        try log.run(.shell("c2", "pwd"))
        try log.say("m1", "Found it.")
        try log.run(.shell("c3", "ls"))
        let now = screen(log)
        #expect(now.kinds == ["user", "work", "text", "work"])
        #expect(now.works.map { $0.parts.map(\.id) } == [["r1", "c1", "r2", "c2"], ["c3"]])
        // Only the latest is still going, and only while the turn is open.
        #expect(now.works.map(\.isLive) == [false, true])
        try log.endTurn()
        #expect(screen(log).works.map(\.isLive) == [false, false])
    }

    @Test func whatIsBeingDoneIsTheStatussAndJoinsTheRunWhenItIsOver() throws {
        var log = Log()
        try log.startTurn()
        try log.run(.shell("c1", "ls"))
        let tests = Log.Call.shell("c2", "pnpm test")
        try log.begin(tests)
        let during = screen(log)
        #expect(during.works.map { $0.parts.map(\.id) } == [["c1"]])
        #expect(during.doingID == "c2")
        try log.finish(tests, output: "Tests  3 passed (3)")
        let after = screen(log)
        #expect(after.works.map { $0.parts.map(\.id) } == [["c1", "c2"]])
        // The row stays itself.
        #expect(after.works.first?.id == during.works.first?.id)
        #expect(after.status?.doing == nil)
    }

    @Test func aRunWithNothingOverYetIsNoRow() throws {
        var log = Log()
        try log.startTurn()
        try log.begin(.shell("c1", "pnpm test"))
        let now = screen(log)
        #expect(now.kinds == ["user"])
        #expect(now.doingID == "c1")
    }

    @Test func theOutputOfTheCallBeingMadeFollowsIt() throws {
        var log = Log()
        try log.startTurn()
        try log.begin(.shell("c1", "pnpm test"))
        let now = screen(log, streaming: ["c1": [.toolOutput: "✓ limiter"]])
        guard case .part(.step(let step))? = now.status?.doing else {
            Issue.record("nothing is being done")
            return
        }
        #expect(step.output == "✓ limiter")
        #expect(step.status == .running)
    }

    @Test func anAnswerCutsTheRunOnlyOnceItHasWords() throws {
        var log = Log()
        try log.startTurn()
        try log.run(.shell("c1", "ls"))
        try log.add(.itemStarted(Item(id: "m1", title: "Message", detail: .agentMessage(text: ""))))
        let silent = screen(log)
        #expect(silent.kinds == ["user", "work"])
        #expect(silent.works.map(\.isLive) == [true])
        #expect(silent.status?.doing == .speaking)
        let speaking = screen(log, streaming: ["m1": [.text: "It"]])
        #expect(speaking.kinds == ["user", "work", "text"])
        #expect(speaking.works.map(\.isLive) == [false])
        #expect(speaking.status?.doing == .speaking)
    }

    @Test func nothingIsBeingDoneWhileTheUserIsAsked() throws {
        var log = Log()
        try log.startTurn()
        try log.run(.shell("c1", "ls"))
        try log.add(
            .approvalRequested(
                ApprovalRequested(
                    approvalID: "0193a6c9-0000-7000-8000-000000000001", kind: .deploy, summary: "Deploy?", details: [:])
            ))
        let now = screen(log)
        #expect(now.status?.doing == nil)
        #expect(now.works.map(\.isLive) == [false])
    }
}

@Suite("What is said while the agent works")
struct MidTurnTests {
    @Test func aMessageWaitsBelowTheWorkAndStandsWhereItWasHeard() throws {
        var log = Log()
        try log.startTurn()
        try log.run(.shell("c1", "ls"))
        let seq = try log.userMessage("Skip the snapshots", mode: .steer)
        try log.run(.shell("c2", "pwd"))
        // Not heard: the work goes on as one run, and the message is last.
        let before = screen(log)
        #expect(before.kinds == ["user", "work", "user"])
        #expect(before.works.map { $0.parts.map(\.id) } == [["c1", "c2"]])
        #expect(before.works.map(\.isLive) == [true])

        try log.hear(seq)
        try log.run(.shell("c3", "ls"))
        let after = screen(log)
        #expect(after.kinds == ["user", "work", "user", "work"])
        #expect(after.works.map { $0.parts.map(\.id) } == [["c1", "c2"], ["c3"]])
        #expect(after.entries[2].id == before.entries[2].id)
    }

    @Test func oneThatOutlastsTheTurnStartsTheNext() throws {
        var log = Log()
        try log.startTurn()
        let seq = try log.userMessage("And then?")
        try log.say("m1", "Done.")
        try log.endTurn()
        try log.add(.turnStarted(TurnStarted(trigger: .user, inputSeqs: [seq])))
        try log.run(.shell("c1", "ls"))
        #expect(screen(log).kinds == ["user", "text", "turnEnd", "user", "work"])
    }

    @Test func aSteerIsHeardBeforeAnEarlierMessageThatQueues() throws {
        var log = Log()
        try log.startTurn()
        let queued = try log.userMessage("Later")
        let steer = try log.userMessage("Now", mode: .steer)
        try log.hear(steer)
        try log.run(.shell("c1", "ls"))
        try log.hear(queued)
        let texts = screen(log).entries.compactMap { if case .userMessage(let s) = $0 { s.text } else { nil } }
        #expect(texts == ["Run the tests", "Now", "Later"])
    }

    @Test func aMessageKeepsItsIdOnceTheServerHasIt() throws {
        var log = Log()
        try log.startTurn()
        try log.say("m1", "Done.")
        try log.endTurn()
        var inputs = log.inputs()
        inputs.pending = [PendingSend(clientMsgID: "msg-9", text: "Thanks", isSteer: false, failure: nil)]
        let sending = ThreadMapper.screen(inputs, now: log.now)
        try log.add(.messageUser(MessageUser(clientMsgID: "msg-9", text: "Thanks")), inTurn: false)
        #expect(sending.entries.last?.id == screen(log).entries.last?.id)
    }

    /// The server refused a new thread: the page says it did not start, and
    /// why, rather than that it is starting.
    @Test func aRefusedNewThreadIsNotStarting() throws {
        var inputs = Log().inputs(thread: nil)
        inputs.pending = [PendingSend(clientMsgID: "msg-1", text: "Snake", isSteer: false, failure: nil)]
        #expect(ThreadMapper.screen(inputs).status?.text == "Starting…")
        inputs.pending[0].failure = "Connect an account."
        let refused = ThreadMapper.screen(inputs)
        #expect(refused.status?.text == "Not started")
        #expect(refused.status?.mark == .fail)
        guard case .userMessage(let message)? = refused.entries.last else {
            Issue.record("no message row")
            return
        }
        #expect(message.fate == .cancelled(reason: "Not sent: Connect an account."))
    }
}

@Suite("A call and what came of it are told once")
struct ToldOnceTests {
    private static let approval: UUIDString = "0193a6c9-0000-7000-8000-000000000001"
    private static let artifact: UUIDString = "0193a6ca-0000-7000-8000-000000000001"

    private func nanode(_ id: String, _ tool: String, _ input: JSONValue = [:]) -> Log.Call {
        Log.Call(id: id, title: tool, tool: tool, channel: .nanode, input: input)
    }

    private func pushed(_ branch: String = "main") -> EventBody {
        .gitPushed(
            GitPushed(
                repo: "northwind/api", ref: "refs/heads/\(branch)", oldSHA: String(repeating: "a", count: 40),
                newSHA: String(repeating: "b", count: 40)))
    }

    private func made(_ kind: NanodeProto.ArtifactKind) -> EventBody {
        .artifactCreated(ArtifactCreated(artifactID: Self.artifact, kind: kind, title: "It", stored: kind == .video))
    }

    /// The call each point of the thread was brought about by, if it tells it.
    private func landmarkSteps(_ screen: ThreadScreenState) -> [String?] {
        screen.entries.reduce(into: []) { steps, entry in
            if case .landmark(let landmark) = entry { steps.append(landmark.step?.id) }
        }
    }

    @Test func theCallThatAskedIsItsApproval() throws {
        var log = Log()
        try log.startTurn()
        let asking = nanode("c1", "request_approval", ["summary": "Deploy?"])
        try log.begin(asking)
        try log.add(
            .approvalRequested(
                ApprovalRequested(
                    approvalID: Self.approval, kind: .deploy, summary: "Deploy?", itemID: "c1")))
        #expect(screen(log).kinds == ["user", "approval"])
        try log.add(.approvalResolved(ApprovalResolved(approvalID: Self.approval, decision: .approved, by: .user)))
        // Decided, and the call not answered yet: nothing is being asked.
        #expect(screen(log).doingID == nil)
        try log.finish(asking)
        #expect(screen(log).kinds == ["user", "approval"])
    }

    @Test func anAnswerOnItsWayIsNoLongerAsked() throws {
        var log = Log()
        try log.startTurn()
        try log.add(.approvalRequested(ApprovalRequested(approvalID: Self.approval, kind: .deploy, summary: "Deploy?")))
        #expect(screen(log).pendingApproval?.id == Self.approval.rawValue)
        var inputs = log.inputs()
        inputs.answeredApprovals = [Self.approval.rawValue: true]
        let sending = ThreadMapper.screen(inputs, now: log.now)
        #expect(sending.pendingApproval == nil)
        guard case .approval(let approval)? = sending.entries.last else {
            Issue.record("no approval")
            return
        }
        #expect(approval.resolution == .sending(approved: true))
    }

    @Test func aPushIsItsPointWhicheverIsHeardOfFirst() throws {
        for pointFirst in [true, false] {
            var log = Log()
            try log.startTurn()
            try log.run(.shell("c1", "pnpm test"))
            let push = Log.Call.shell("c2", "git push origin HEAD:main")
            try log.begin(push)
            #expect(screen(log).doingID == "c2")
            if pointFirst { try log.add(pushed()) }
            #expect(screen(log).doingID == (pointFirst ? nil : "c2"))
            try log.finish(push)
            if !pointFirst { try log.add(pushed()) }
            let now = screen(log)
            #expect(now.kinds == ["user", "work", "landmark"])
            #expect(now.works.map { $0.parts.map(\.id) } == [["c1"]])
            // Its output is one tap away.
            #expect(landmarkSteps(now) == ["c2"])
            #expect(now.work(telling: "c2")?.parts.map(\.id) == ["c2"])
        }
    }

    @Test func aPushThatDidMoreKeepsItsStep() throws {
        var log = Log()
        try log.startTurn()
        try log.run(.shell("c1", "git commit -am 'Fix the limiter' && git push"))
        try log.add(pushed("fix/limiter"))
        let now = screen(log)
        #expect(now.kinds == ["user", "work", "landmark"])
        #expect(landmarkSteps(now) == [nil])
    }

    @Test func aPushThatFailedOrIsASubagentsKeepsItsStep() throws {
        var failed = Log()
        try failed.startTurn()
        let push = Log.Call.shell("c1", "git push")
        try failed.begin(push)
        try failed.finish(push, status: .error, output: "rejected")
        #expect(screen(failed).kinds == ["user", "work"])
        // One that went through afterwards is another call's.
        try failed.add(pushed("fix/limiter"))
        #expect(screen(failed).kinds == ["user", "work", "landmark"])

        var helped = Log()
        try helped.startTurn()
        try helped.begin(.subagent("a1", title: "Ship it", prompt: "p"))
        try helped.run(.shell("c1", "git push", agent: "a1"))
        try helped.add(pushed("fix/limiter"))
        let now = screen(helped)
        #expect(landmarkSteps(now) == [nil])
        let agents = now.entries.compactMap { if case .agents(let s) = $0 { s.agents } else { nil } }.flatMap(\.self)
        #expect(agents.map { $0.steps.map(\.id) } == [["c1"]])
    }

    @Test func aPullRequestAndARecordingAreTheirCards() throws {
        var log = Log()
        try log.startTurn()
        try log.run(nanode("c1", "record_screen", ["action": "start"]))
        let stop = nanode("c2", "record_screen", ["action": "stop"])
        try log.begin(stop)
        try log.add(made(.video))
        try log.finish(stop)
        let open = nanode("c3", "open_pull_request", ["title": "Rate-limit logins"])
        try log.begin(open)
        try log.add(made(.pullRequest))
        try log.finish(open)
        let now = screen(log)
        #expect(now.kinds == ["user", "work", "artifact", "artifact"])
        #expect(now.works.map { $0.parts.map(\.id) } == [["c1"]])
    }

    @Test func somethingElseTheAgentMadeTakesNoStep() throws {
        var log = Log()
        try log.startTurn()
        try log.run(.shell("c1", "pnpm build"))
        try log.add(made(.preview))
        #expect(screen(log).kinds == ["user", "work", "artifact"])
    }
}

@Suite("Points the thread passes")
struct LandmarkTests {
    @Test func aCompactionIsAPointWithItsTokens() throws {
        var log = Log()
        try log.startTurn()
        try log.run(.shell("c1", "ls"))
        try log.add(
            .contextCompacted(ContextCompacted(tokensBefore: 171_200, tokensAfter: 18_400, summaryChars: 5_200)))
        try log.run(.shell("c2", "pwd"))
        let now = screen(log)
        #expect(now.kinds == ["user", "work", "landmark", "work"])
        #expect(now.landmarks == [.compacted(before: 171_200, after: 18_400)])
    }

    @Test func theHourIsSaidAfterAWhileOfNothing() throws {
        var log = Log()
        try log.startTurn()
        try log.say("m1", "Done.")
        try log.endTurn()
        try log.add(.messageUser(MessageUser(clientMsgID: "a", text: "Thanks")), inTurn: false, after: 600)
        #expect(screen(log).landmarks.isEmpty)
        try log.add(.messageUser(MessageUser(clientMsgID: "b", text: "One more")), inTurn: false, after: 7_200)
        let now = screen(log)
        #expect(now.landmarks.count == 1)
        guard case .time(let words)? = now.landmarks.first else {
            Issue.record("not the hour")
            return
        }
        #expect(words == Formats.moment(log.now, now: log.now))
        // It is said before what came after the pause.
        #expect(now.kinds.suffix(2) == ["landmark", "user"])
    }

    @Test func aThreadDoesNotOpenWithTheHour() throws {
        var log = Log()
        try log.startTurn()
        #expect(screen(log).kinds == ["user"])
    }
}

@Suite("When something happened")
struct MomentTests {
    private let calendar: Calendar = {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "UTC")!
        return calendar
    }()
    /// Wednesday, 16 December 2026, 14:05 UTC.
    private let now = Date(timeIntervalSince1970: 1_797_429_900)

    private func moment(daysAgo: Int) -> String {
        Formats.moment(now.addingTimeInterval(-Double(daysAgo) * 86_400), now: now, calendar: calendar)
    }

    @Test func nearDaysByNameAndFarOnesByDate() {
        #expect(moment(daysAgo: 0).hasPrefix("Today"))
        #expect(moment(daysAgo: 1).hasPrefix("Yesterday"))
        #expect(moment(daysAgo: 2).hasPrefix("Monday"))
        #expect(moment(daysAgo: 30).hasPrefix("Nov 16"))
    }
}
