import Foundation
import NanodeProto
import Testing

// What the Live Activity says in every state, from the news as the control
// plane sends it.

private let thread = UUIDString("11111111-1111-4111-8111-111111111111")
private let other = UUIDString("22222222-2222-4222-8222-222222222222")
private let approval = UUIDString("33333333-3333-4333-8333-333333333333")
private let began = Timestamp(millisecondsSince1970: 1_800_000_000_000)
private func later(_ seconds: Int64) -> Timestamp {
    Timestamp(millisecondsSince1970: began.millisecondsSince1970 + seconds * 1000)
}

private func call(
    _ tool: String, _ input: [String: JSONValue], channel: ToolChannel = .shell, status: ToolStatus = .running,
    output: String? = nil, truncated: Bool = false, exit: Int? = nil
) -> Item {
    Item(
        id: "i", title: tool,
        detail: .toolCall(
            ToolCall(
                tool: tool, channel: channel, input: .object(input), status: status,
                output: output.map { ToolOutput(text: $0, truncated: truncated, totalBytes: Int64($0.utf8.count)) },
                exitCode: exit)))
}

private func working(_ id: UUIDString = thread, last: Item? = nil, now: Item? = nil) -> LiveThread {
    LiveThread(id: id, title: "Fix the promo code total", phase: .working, since: began, last: last, now: now)
}

private func asking(_ details: [String: JSONValue] = ["command": "pnpm run deploy --env=staging"]) -> LiveThread {
    LiveThread(
        id: thread, title: "Fix the promo code total", phase: .asking, since: began, until: later(188),
        ask: ApprovalRequested(approvalID: approval, kind: .deploy, summary: "Put it on staging?", details: details))
}

private func ended(
    _ end: TurnCompleted, said: String? = nil, last: Item? = nil, pull: UUIDString? = nil, video: UUIDString? = nil
) -> LiveThread {
    LiveThread(
        id: thread, title: "Fix the promo code total", phase: .ended, since: began, until: later(305),
        last: last, end: end, said: said, pullRequest: pull, video: video)
}

private func story(_ threads: LiveThread..., more: Int = 0, hand: LiveHand? = nil, lost: Bool = false) -> LiveStory {
    LiveStory(LiveNews(n: 7, at: later(60), threads: threads, more: more), hand: hand, lost: lost)
}

@Suite("One thread on the Live Activity")
struct LiveCardTests {
    @Test func startingHasNothingToStop() {
        let card = card(LiveThread(id: thread, title: "", phase: .starting, since: began))
        #expect(card.title == "New thread")
        #expect(card.mark == .boot && card.big == "Starting its computer")
        #expect(card.clock == .time(since: began.date))
        #expect(card.buttons == [.reply])
    }

    @Test func workingSaysWhatItDidAndWhatItIsAt() {
        let card = card(
            working(
                last: call("bash", ["command": "pnpm test"], status: .ok, output: "Tests  38 passed (38)\n"),
                now: call("edit", ["path": "/workspace/shop/src/promo.ts"], channel: .files)))
        #expect(card.small == .did("Ran the tests · 38 passed"))
        #expect(card.big == "Editing promo.ts")
        #expect(card.mark == .write)
        #expect(card.beat == 7)
        #expect(card.buttons == [.stop(turn: Int(began.millisecondsSince1970)), .reply])
    }

    @Test func betweenCallsItThinks() {
        let card = card(working())
        #expect(card.mark == .think && card.big == "Thinking" && card.small == nil)
    }

    /// cargo tells a run in parts: the end of it is not the whole.
    @Test func aCutOutputNeverGivesAWrongCount() {
        let run = call(
            "bash", ["command": "cargo test"], status: .ok, output: "test result: ok. 3 passed; 0 failed\n",
            truncated: true)
        #expect(card(working(last: run)).small == .did("Ran the tests"))
        let jest = call(
            "bash", ["command": "pnpm test"], status: .ok, output: "Tests:  63 passed, 63 total\n", truncated: true)
        #expect(card(working(last: jest)).small == .did("Ran the tests · 63 passed"))
    }

    @Test func waitingNamesTheTask() {
        let card = card(LiveThread(id: thread, title: "T", phase: .waiting, since: began, task: "GitHub checks"))
        #expect(card.mark == .wait && card.big == "Waiting for GitHub checks")
    }

    @Test func askingShowsTheExactCommand() {
        let card = card(asking())
        #expect(card.mark == .ask && card.big == "Put it on staging?" && card.small == nil)
        #expect(card.detail == .code("pnpm run deploy --env=staging"))
        #expect(card.buttons == [.deny(approval: approval.rawValue), .approve(approval: approval.rawValue)])
        #expect(card.clock == .time(since: began.date, stopped: later(188).date))
        #expect(card.word == "Decide")
    }

    @Test func aPushToTheMainBranchNamesIt() {
        let push = PushDefaultBranchDetails(
            repo: "acme/shop", ref: "refs/heads/main", oldSHA: String(repeating: "a", count: 40),
            newSHA: String(repeating: "b", count: 40))
        #expect(card(asking(push.details)).detail == .code("acme/shop → main"))
    }

    @Test func hiddenCharactersInACommandAreShown() {
        #expect(card(asking(["command": "rm \u{202E}x"])).detail == .code("rm [U+202E]x"))
    }

    @Test(arguments: ["echo " + String(repeating: "x", count: 80), "make clean\nrm -rf /"])
    func whatDoesNotFitIsNotApprovedHere(command: String) {
        #expect(card(asking(["command": .string(command)])).buttons == [.deny(approval: approval.rawValue), .review])
    }

    @Test func aLongQuestionOrASecondFieldIsNotApprovedHere() {
        var long = asking(["command": .string("pnpm run deploy --env=staging --region=eu-central-1")])
        #expect(card(long).buttons.last == .approve(approval: approval.rawValue))
        long.ask?.summary = "Put the new price breakdown on the staging server now?"
        #expect(card(long).buttons.last == .review)
        #expect(card(asking(["command": "make deploy", "target": "production"])).buttons.last == .review)
    }

    @Test(
        arguments: [
            ["command": "make deploy…[90 bytes cut]"],
            ["command": .null],
            ["amount": 500],
            ["command": "make deploy", "env": .null],
        ] as [[String: JSONValue]])
    func whatIsNotToldWholeIsNotApprovedHere(details: [String: JSONValue]) {
        #expect(card(asking(details)).buttons == [.deny(approval: approval.rawValue), .review])
    }

    @Test func aPushWithMoreToItIsNotApprovedHere() {
        let push = PushDefaultBranchDetails(
            repo: "acme/shop", ref: "refs/heads/main", oldSHA: String(repeating: "a", count: 40),
            newSHA: String(repeating: "b", count: 40))
        #expect(card(asking(push.details)).buttons.last == .approve(approval: approval.rawValue))
        #expect(card(asking(push.details.merging(["force": true]) { $1 })).buttons.last == .review)
    }

    @Test func aLongResultTakesThePlaceOfTheLastStep() {
        let end = TurnCompleted(status: .completed, durationMs: 1),
            long = "Every price on the checkout page now follows the currency."
        let passed = call("bash", ["command": "pnpm test"], status: .ok)
        #expect(card(ended(end, said: long, last: passed)).small == nil)
        #expect(card(ended(end, said: "Total is fixed.", last: passed)).small != nil)
    }

    @Test func anAnswerShowsAtOnceAndOnlyForItsQuestion() {
        let said = card(asking(), hand: .answered(approval: approval.rawValue, approved: true))
        #expect(said.small == .did("You said yes") && said.mark == .think && said.buttons.isEmpty)
        #expect(card(asking(), hand: .answered(approval: "another", approved: true)).mark == .ask)
    }

    @Test func stoppingAsksFirst() {
        let turn = Int(began.millisecondsSince1970), id = thread.rawValue
        let last = call("bash", ["command": "pnpm test"], status: .ok)
        let asked = card(working(last: last), hand: .askedToStop(thread: id, turn: turn, at: later(50).date))
        #expect(asked.big == "Stop the agent?" && asked.small == nil)
        #expect(asked.buttons == [.keepGoing, .reallyStop(turn: turn)])
        #expect(card(working(last: last), hand: .stopping(thread: id, turn: turn)).buttons.isEmpty)
        // Left alone, it is taken back.
        #expect(card(working(last: last), hand: .askedToStop(thread: id, turn: turn, at: began.date)).big == "Thinking")
        // About a turn that is over: void.
        #expect(
            card(
                working(last: last),
                hand: .askedToStop(thread: id, turn: Int(later(-60).millisecondsSince1970), at: later(50).date)
            ).buttons.first == .stop(turn: turn))
    }

    @Test func doneSaysWhatCameOfIt() {
        let card = card(
            ended(
                TurnCompleted(status: .completed, durationMs: 305_000),
                said: "**Total is fixed.** The discount was applied twice.\n\nMore.",
                last: call("bash", ["command": "pnpm test"], status: .ok, output: "Tests  38 passed (38)"), pull: other,
                video: approval))
        #expect(card.mark == .done && card.big == "Total is fixed")
        #expect(card.small == .did("Ran the tests · 38 passed"))
        #expect(card.clock == .words("Took 5 min"))
        #expect(card.buttons == [.artifact(other.rawValue, .pullRequest), .artifact(approval.rawValue, .video)])
    }

    @Test func doneWithNothingMadeOpensTheThread() {
        let card = card(ended(TurnCompleted(status: .completed, durationMs: 1)))
        #expect(card.big == "Done" && card.buttons == [.open])
    }

    @Test func failedSaysWhy() {
        let card = card(
            ended(
                TurnCompleted(
                    status: .failed, error: ErrorInfo(code: .modelError, message: "The password was refused"),
                    durationMs: 1)))
        #expect(card.mark == .fail && card.big == "Something went wrong")
        #expect(card.detail == .words("The password was refused"))
        #expect(card.word == "Help")
    }

    @Test func stoppedIsTheUsers() {
        let card = card(ended(TurnCompleted(status: .aborted, abortedBy: .user, durationMs: 1)))
        #expect(card.mark == .stop && card.big == "You stopped the agent")
        // Anyone else stopping it is a problem.
        let limit = self.card(ended(TurnCompleted(status: .aborted, abortedBy: .maxTurn, durationMs: 1)))
        #expect(limit.mark == .fail && limit.detail == .words("Stopped: the turn reached its longest time"))
    }

    private func card(_ thread: LiveThread, hand: LiveHand? = nil, lost: Bool = false) -> LiveCard {
        story(thread, hand: hand, lost: lost).card!
    }

    @Test func oldNewsSaysSoButAnEndingStands() {
        let lost = card(working(), lost: true)
        #expect(lost.mark == .offline && lost.big == "Can’t reach the agent")
        #expect(lost.small == .lastHeard(later(60).date) && lost.clock == .none && lost.buttons == [.open])
        #expect(card(ended(TurnCompleted(status: .completed, durationMs: 1)), lost: true).mark == .done)
    }
}

@Suite("Several threads on the Live Activity")
struct LiveStoryTests {
    @Test func severalShareItAsAList() {
        let story = story(working(), working(other), more: 2)
        #expect(story.card == nil && story.rows.count == 2 && story.count == 4)
    }

    @Test func oneThatNeedsTheUserTakesItOver() {
        let story = story(asking(), working(other))
        #expect(story.card?.mark == .ask)
        #expect(story.card?.clock == .words("1 other working"))
        // Answered: the list is back.
        #expect(
            LiveStory(
                LiveNews(n: 1, at: began, threads: [asking(), working(other)]),
                hand: .answered(approval: approval.rawValue, approved: false)
            ).card == nil)
    }
}

@Suite("Words for the Live Activity")
struct LiveWordsTests {
    @Test(arguments: [(0.2, "1 sec"), (40, "40 sec"), (305, "5 min"), (3600, "1 hr"), (3900, "1 hr 5 min")])
    func lengths(seconds: Double, words: String) { #expect(LiveCard.length(seconds) == words) }

    @Test(arguments: [
        ("Fixed `promo.ts` in v1.2. All pass.", "Fixed promo.ts in v1.2"),
        ("# Summary\nIt works", "Summary"),
        ("Is this what you wanted?", "Is this what you wanted?"),
    ])
    func headlines(said: String, words: String) { #expect(LiveCard.headline(said) == words) }

    @Test func nothingSaidHasNoHeadline() { #expect(LiveCard.headline("\n") == nil) }
}
