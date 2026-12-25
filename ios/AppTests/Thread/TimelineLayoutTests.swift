import Foundation
import Testing

// Which rows a page has, in what order, and the room above each.

private let live = ThreadStatusState(tone: .agent, mark: .work, text: "Working", since: nil)

private func message(_ id: String, _ fate: MessageFate = .taken) -> ThreadEntry {
    .userMessage(UserMessageState(id: id, text: "Hi", isSteer: false, fate: fate))
}

private func said(_ id: String) -> ThreadEntry {
    .agentText(AgentTextState(id: id, text: "So.", streaming: false))
}

private func work(_ id: String, isLive: Bool = false) -> ThreadEntry {
    .work(
        WorkState(
            id: id, parts: [.step(StepState(id: id, action: .shell(command: "ls", note: nil), status: .ok))],
            isLive: isLive))
}

private func ended(_ id: String) -> ThreadEntry {
    .turnEnd(TurnEndState(id: id, outcome: .completed, detail: nil))
}

private func ids(_ entries: [ThreadEntry], _ status: ThreadStatusState? = live) -> [String] {
    TimelineLayout.rows(entries, status: status).map(\.id)
}

private func gaps(_ entries: [ThreadEntry], _ status: ThreadStatusState? = nil) -> [CGFloat] {
    TimelineLayout.rows(entries, status: status).map(\.gap)
}

@Suite("The row that says what is happening now")
struct NowRowLayoutTests {
    @Test func oneRowTellsATurnFromItsStartToHowItEnded() {
        let start = ids([message("a")])
        let during = ids([message("a"), work("w", isLive: true), said("t")])
        let over = ids([message("a"), work("w"), said("t"), ended("9")], nil)
        #expect(start == ["user:a", "now:user:a"])
        #expect(during.last == "now:user:a")
        #expect(over.last == "now:user:a")
    }

    @Test func everyTurnHasItsOwn() {
        let rows = ids([message("a"), ended("1"), message("b"), ended("2")], nil)
        #expect(rows == ["user:a", "now:user:a", "user:b", "now:user:b"])
        // A turn nobody asked for follows the one before it.
        let again = ids([message("a"), ended("1")])
        #expect(again == ["user:a", "now:user:a", "now:turnEnd:1"])
        #expect(Set(again).count == again.count)
    }

    @Test func whatTheAgentHasNotHeardStandsBelowIt() {
        #expect(
            ids([message("a"), work("w", isLive: true), message("b", .waiting)])
                == ["user:a", "work:w", "now:user:a", "user:b"])
        // Nothing else is going on: it is about this message.
        #expect(ids([message("a", .waiting)]) == ["user:a", "now:user:a"])
        #expect(
            ids([message("a"), ended("1"), message("b", .sent)])
                == ["user:a", "now:user:a", "user:b", "now:user:b"])
    }

    @Test func aMessageTakenInIsAnsweredByANewRowUnderIt() {
        #expect(
            ids([message("a"), work("w"), message("b"), work("v", isLive: true)])
                == ["user:a", "work:w", "user:b", "work:v", "now:user:b"])
    }

    @Test func itGoesOnFromTheWorkAboveIt() {
        let rows = TimelineLayout.rows([message("a"), work("w", isLive: true)], status: live)
        #expect(rows.last?.content == .now(.doing(live, joined: true)))
        #expect(rows.last?.gap == 0)
        let apart = TimelineLayout.rows([message("a"), work("w"), said("t")], status: live)
        #expect(apart.last?.content == .now(.doing(live, joined: false)))
    }

    @Test func aThreadAtRestHasNone() {
        let asleep = ThreadStatusState(tone: .idle, mark: .rest, text: "Paused", since: nil)
        #expect(ids([message("a")], asleep) == ["user:a"])
        #expect(ids([message("a")], nil) == ["user:a"])
    }
}

@Suite("The room between rows")
struct TimelineGapTests {
    @Test func aNewExchangeStandsFurtherOffThanAnAnswer() {
        let gaps = gaps([message("a"), said("t"), message("b")])
        #expect(gaps == [16, 24, 32])
    }

    @Test func whatIsMadeTogetherIsSeenTogether() {
        func made(_ id: String, _ kind: ArtifactCardKind, expired: Bool = false) -> ThreadEntry {
            .artifact(ArtifactState(id: id, kind: kind, title: id, expired: expired))
        }
        #expect(gaps([said("t"), made("1", .video), made("2", .file)]) == [16, 16, 8])

        // What has only a name is a list on one card, until something else
        // comes between.
        let rows = TimelineLayout.rows(
            [
                made("1", .video), made("2", .file), made("3", .pullRequest), made("4", .video, expired: true),
                said("t"), made("5", .file),
            ], status: nil)
        #expect(rows.map(\.gap) == [16, 8, 0, 0, 16, 16])
        #expect(rows.map(\.joinsAbove) == [false, false, true, true, false, false])
        #expect(rows.map(\.joinsBelow) == [false, true, true, false, false, false])
    }

    @Test func aLineHoldsPartOfTheRoomItself() {
        // Seen between the words, the distance is the same.
        #expect(gaps([said("t"), work("w"), said("s")]) == [16, 16 - TimelineLayout.hold, 16 - TimelineLayout.hold])
    }

    @Test func changesNotReadYetTakeNoRoom() {
        let unread = ThreadEntry.unreadChanges(turnEndID: "9")
        #expect(gaps([said("t"), unread, said("s")]) == [16, 0, 16])
    }
}

@Suite("What has changed as a turn ended")
struct ChangesPlaceTests {
    private let thread = [message("a"), said("t"), ended("9")]

    /// This line put in each of the files.
    private func diff(_ line: String = "one", in paths: String...) -> [RepoDiffState] {
        let files = paths.map { path in
            var file = FileDiffState(path: path)
            file.add(line, .added)
            return file
        }
        return [RepoDiffState(path: "api", base: "8f3a2c1", files: files, text: "", truncated: false)]
    }

    private func changes(
        _ read: [String: [RepoDiffState]], mayAsk: Bool = true, in entries: [ThreadEntry]? = nil
    ) -> [String] {
        ThreadMapper.withChanges(entries ?? thread, read: read, mayAsk: mayAsk).map(\.id)
    }

    @Test func itStandsBeforeTheTurnsLastWord() {
        #expect(changes(["9": diff(in: "a.ts")]) == ["user:a", "text:t", "changes:9", "turnEnd:9"])
        #expect(changes(["9": diff(in: "a.ts")], mayAsk: false) == ["user:a", "text:t", "changes:9", "turnEnd:9"])
    }

    @Test func unreadItIsAskedForOnlyWhereItMayBe() {
        #expect(changes([:]) == ["user:a", "text:t", "unreadChanges:9", "turnEnd:9"])
        #expect(changes([:], mayAsk: false) == ["user:a", "text:t", "turnEnd:9"])
        // Asked for: none came, or it changed no file.
        #expect(changes(["9": []]) == ["user:a", "text:t", "turnEnd:9"])
        #expect(changes(["9": diff()]) == ["user:a", "text:t", "turnEnd:9"])
    }

    @Test func aCardStaysWhereItWasWhenAnotherTurnEnds() {
        let more = thread + [message("b"), ended("12")]
        func cards(_ second: [RepoDiffState]) -> [String] {
            changes(["9": diff(in: "a.ts"), "12": second], in: more).filter { $0.hasPrefix("changes") }
        }
        #expect(
            changes(["9": diff(in: "a.ts")], in: more)
                == ["user:a", "text:t", "changes:9", "turnEnd:9", "user:b", "unreadChanges:12", "turnEnd:12"])
        #expect(cards(diff(in: "a.ts", "b.ts")) == ["changes:9", "changes:12"])
        // The second turn changed nothing more.
        #expect(cards(diff(in: "a.ts")) == ["changes:9"])
        // It wrote the line anew: as many lines, and another diff to open.
        #expect(cards(diff("two", in: "a.ts")) == ["changes:9", "changes:12"])
    }
}

@Suite("A run folded into a sentence")
struct RunFoldTests {
    /// What stands while every run is folded.
    private func folded(_ entries: [ThreadEntry], _ status: ThreadStatusState? = nil, isCut: Bool = false) -> [String] {
        TimelineLayout.rows(entries, status: status, isCut: isCut).flatMap { row in
            [row.summary?.id, row.folds ? nil : row.id].compactMap(\.self)
        }
    }

    private func settled(_ id: String, _ resolution: ApprovalAnswer) -> ThreadEntry {
        .approval(
            ApprovalState(
                id: id, kind: .deploy, summary: "Deploy", details: [], resolution: resolution, enforced: false))
    }

    @Test func itsFirstSentenceItsLastWordsAndItsEndStay() {
        let run = [message("a"), said("s"), work("w"), said("t"), work("v"), said("u"), ended("1")]
        #expect(folded(run) == ["user:a", "sum:w", "text:u", "now:user:a"])
        #expect(ids(run, nil) == ["user:a", "text:s", "work:w", "text:t", "work:v", "text:u", "now:user:a"])
    }

    @Test func theSentenceTellsAllOfItsWork() throws {
        let rows = TimelineLayout.rows([message("a"), work("w"), said("t"), work("v"), ended("1")], status: nil)
        let row = try #require(rows.first { $0.summary != nil })
        #expect(row.id == "work:w")
        #expect(row.summary?.parts.map(\.id) == ["w", "v"])
        // The two that fold the run and open it are about the same one.
        #expect(row.run != nil && row.run == rows.last?.run)
    }

    @Test func oneStretchOfWorkIsItsOwnSummary() {
        let run = [message("a"), said("s"), work("w"), said("t"), ended("1")]
        #expect(folded(run) == ids(run, nil))
        #expect(TimelineLayout.rows(run, status: nil).last?.run == nil)
    }

    @Test func whatTheUserSaidMeanwhileStaysWhereItWasSaid() {
        let run = [
            message("a"), work("w"), said("t"), work("v"), message("b"), work("x"), said("u"), work("y"), said("z"),
            ended("1"),
        ]
        #expect(folded(run) == ["user:a", "sum:w", "user:b", "sum:x", "text:z", "now:user:b"])
        #expect(Set(TimelineLayout.rows(run, status: nil).compactMap(\.run)).count == 1)
    }

    @Test func aQuestionThatWaitsStaysAndASettledOneFolds() {
        let run = [message("a"), work("w"), said("t"), work("v")]
        #expect(folded(run + [settled("q", .pending)]) == ["user:a", "sum:w", "approval:q"])
        #expect(
            folded(run + [settled("q", .approved), said("u"), ended("1")]) == [
                "user:a", "sum:w", "text:u", "now:user:a",
            ])
    }

    @Test func workThatGoesOnKeepsTheRowThatSaysSo() {
        let run = [message("a"), work("w"), said("t"), work("v", isLive: true)]
        #expect(folded(run, live) == ["user:a", "sum:w", "now:user:a"])
    }

    @Test func aRunWhoseBeginningIsNotLoadedDoesNotLookWhole() {
        let cut = [work("w"), said("t"), work("v"), said("u"), ended("1")]
        let whole = [message("a"), work("x"), said("y"), work("z"), said("o"), ended("2")]
        #expect(folded(cut + whole, isCut: true).filter { $0.hasPrefix("sum:") } == ["sum:x"])
        #expect(folded(cut + whole).filter { $0.hasPrefix("sum:") } == ["sum:w", "sum:x"])
    }
}
