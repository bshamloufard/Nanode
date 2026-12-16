import Foundation
import NanodeProto
import NanodeSync
import Testing

// The mapping rules of docs/specs/ios-e-background-work.md, each from a log
// of real events read by the package's reducer.

typealias Log = ThreadLogBuilder

private extension ThreadScreenState {
    var stepsCards: [StepsState] {
        entries.compactMap { if case .steps(let s) = $0 { s } else { nil } }
    }
    var agentsCards: [AgentsState] {
        entries.compactMap { if case .agents(let s) = $0 { s } else { nil } }
    }
    var moments: [TaskMomentState] {
        entries.compactMap { if case .taskMoment(let s) = $0 { s } else { nil } }
    }
    /// The kind of each entry, in order: "steps", "agents", "task", ….
    var kinds: [String] {
        entries.map { String($0.id.prefix { $0 != ":" }) }
    }
}

@Suite("Steps and subagents")
struct StepsAndAgentsTests {
    @Test func threeSubagentsShareOneCardInCallOrderWithTheirOwnCalls() throws {
        var log = Log()
        try log.startTurn()
        try log.run(.shell("c1", "git status"))
        let a1 = Log.Call.subagent("a1", title: "Count the files", prompt: "Count them.")
        let a2 = Log.Call.subagent("a2", title: "Read the tests", prompt: "Read them.")
        let a3 = Log.Call.subagent("a3", title: "Recall the build id", prompt: "What is it?", context: "fork")
        try log.begin(a1)
        try log.begin(a2)
        try log.begin(a3)
        // Their calls interleave, and they end out of order.
        try log.run(.shell("x1", "ls tests", agent: "a2"))
        try log.run(.shell("y1", "ls", agent: "a1"))
        try log.run(.shell("z1", "cat build.txt", agent: "a3"))
        try log.run(.shell("y2", "wc -l", agent: "a1"))
        try log.finish(a2, output: "Two test files.", durationMs: 9_000)
        try log.finish(a3, output: "42-blue", durationMs: 2_000)
        try log.finish(a1, output: "There is 1 file.", durationMs: 41_200)
        try log.run(.shell("c2", "git diff"))

        let screen = ThreadMapper.screen(log.inputs(), now: log.now)

        #expect(screen.kinds == ["user", "steps", "agents", "steps"])
        #expect(screen.stepsCards.map { $0.steps.map(\.id) } == [["c1"], ["c2"]])
        let card = try #require(screen.agentsCards.first)
        #expect(card.id == "a1")
        #expect(card.agents.map(\.id) == ["a1", "a2", "a3"])
        #expect(card.agents.map { $0.steps.map(\.id) } == [["y1", "y2"], ["x1"], ["z1"]])
        #expect(card.agents.map(\.forked) == [false, false, true])
        #expect(card.agents.map(\.title) == ["Count the files", "Read the tests", "Recall the build id"])
        #expect(card.agents.map(\.prompt) == ["Count them.", "Read them.", "What is it?"])
        #expect(card.agents.map(\.result) == ["There is 1 file.", "Two test files.", "42-blue"])
        #expect(card.agents.map(\.durationText) == ["41s", "9s", "2s"])
        #expect(card.agents.allSatisfy { $0.status == .ok })
        // A subagent's step is built as a main one is.
        #expect(card.agents[0].steps[0].detail == "ls")
        #expect(card.agents[0].steps[0].output == "ok")
    }

    @Test func theCardKeepsItsIdWhileItGrows() throws {
        var log = Log()
        try log.startTurn()
        let a1 = Log.Call.subagent("a1", title: "One", prompt: "p")
        try log.begin(a1)
        let first = ThreadMapper.screen(log.inputs(), now: log.now)
        try log.begin(.subagent("a2", title: "Two", prompt: "p"))
        try log.begin(.shell("y1", "ls", agent: "a1"))
        let later = ThreadMapper.screen(log.inputs(), now: log.now)

        #expect(first.agentsCards.map(\.id) == ["a1"])
        #expect(later.agentsCards.map(\.id) == ["a1"])
        let agent = try #require(later.agentsCards.first?.agents.first)
        #expect(agent.status == .running)
        #expect(agent.result == nil)
        #expect(agent.durationText == nil)
        #expect(agent.startedAt == log.events[2].ts.date)
        #expect(agent.steps.map(\.status) == [.running])
        #expect(later.agentsCards.first?.working == 2)
    }

    @Test func aFailedSubagentShowsWhy() throws {
        var log = Log()
        try log.startTurn()
        let a1 = Log.Call.subagent("a1", title: "Migrate", prompt: "p")
        try log.begin(a1)
        try log.finish(a1, status: .error, output: "The subagent ran out of time.", durationMs: 1_800_000)
        let agent = try #require(ThreadMapper.screen(log.inputs(), now: log.now).agentsCards.first?.agents.first)
        #expect(agent.status == .error)
        #expect(agent.result == "The subagent ran out of time.")
        #expect(agent.durationText == "30m 0s")
    }

    @Test func aCallWhoseSubagentIsNotLoadedIsShownNowhere() throws {
        var log = Log()
        try log.startTurn()
        try log.run(.shell("c1", "ls"))
        try log.run(.shell("o1", "rm -rf build", agent: "toolu_not_loaded"))
        try log.run(.shell("c2", "pwd"))
        let screen = ThreadMapper.screen(log.inputs(), now: log.now)
        // Not the main agent's own, and it does not cut the card.
        #expect(screen.stepsCards.map { $0.steps.map(\.id) } == [["c1", "c2"]])
        #expect(screen.agentsCards.isEmpty)
    }

    @Test func callsCompletedBeforeTheirSubagentIsHeldStillJoinIt() throws {
        // A page that starts mid-fan-out holds only completed items, and a
        // subagent's calls complete before it does.
        var log = Log()
        try log.startTurn()
        let a1 = Log.Call.subagent("a1", title: "Count", prompt: "p")
        try log.finish(.shell("y1", "ls", agent: "a1"))
        try log.finish(a1, output: "1 file")
        let screen = ThreadMapper.screen(log.inputs(), now: log.now)
        #expect(screen.kinds == ["user", "agents"])
        #expect(screen.agentsCards.first?.agents.first?.steps.map(\.id) == ["y1"])
    }

    @Test func mainCallsAroundAFanOutMakeTwoStepsCards() throws {
        var log = Log()
        try log.startTurn()
        try log.run(.shell("c1", "ls"))
        try log.run(.subagent("a1", title: "One", prompt: "p"))
        try log.run(.shell("c2", "pwd"))
        try log.run(.subagent("a2", title: "Two", prompt: "p"))
        let screen = ThreadMapper.screen(log.inputs(), now: log.now)
        #expect(screen.kinds == ["user", "steps", "agents", "steps", "agents"])
        #expect(screen.agentsCards.map(\.id) == ["a1", "a2"])
    }

    @Test func theStepThatStartedATaskCarriesItsID() throws {
        var log = Log()
        try log.startTurn()
        try log.run(.taskStart("toolu_task", title: "Test suite", command: "npm test"))
        try log.taskStarted("task_1", title: "Test suite", item: "toolu_task")
        let screen = ThreadMapper.screen(
            log.inputs(tasks: [Log.task("task_1", item: "toolu_task")]), now: log.now)
        let step = screen.stepsCards.first?.steps.first
        #expect(step?.taskID == "task_1")
        // Named for the task, with the command as its detail.
        #expect(step?.title == "Start Test suite")
        #expect(step?.detail == "npm test")
        // Its step says it started: no line of its own.
        #expect(screen.moments.isEmpty)
    }

    @Test func theStepThatStartsATaskIsNamedForItWithoutTheTaskList() throws {
        // A thread opened while it sleeps is told of no tasks.
        var log = Log()
        try log.startTurn()
        try log.run(.taskStart("toolu_task", title: "Test suite", command: "npm test"))
        let step = ThreadMapper.screen(log.inputs(), now: log.now).stepsCards.first?.steps.first
        #expect(step?.taskID == nil)
        #expect(step?.title == "Start Test suite")
        #expect(step?.detail == "npm test")
    }
}

@Suite("What the thread is doing, with background tasks")
struct WaitingStatusTests {
    /// A turn whose agent started a task it is told about, said so, and has
    /// nothing else to do.
    func waitingLog() throws -> Log {
        var log = Log()
        try log.startTurn()
        try log.run(.taskStart("toolu_task", title: "Test suite", command: "npm test"))
        try log.taskStarted("task_1", title: "Test suite", item: "toolu_task")
        try log.say("m1", "The tests are running; I will wait for them.")
        return log
    }

    let testSuite = Log.task("task_1", notify: true, item: "toolu_task")

    @Test func aTurnThatOnlyWaitsSaysWhatFor() throws {
        let log = try waitingLog()
        let screen = ThreadMapper.screen(log.inputs(tasks: [testSuite]), now: log.now.addingTimeInterval(2))
        let status = try #require(screen.status)
        #expect(status.text == "Waiting for Test suite")
        #expect(status.mark == .wait)
        #expect(status.tone == .agent)
        #expect(status.since == log.turnStartedAt.map { Timestamp($0).date })
        #expect(status.taskID == "task_1")
        #expect(status.line == .note("No output yet"))
        // The composer still steers and queues: the turn is open.
        #expect(screen.turnOpen)
    }

    @Test func inTheFirstSecondAfterTheMessageItIsStillWorking() throws {
        let log = try waitingLog()
        let inputs = log.inputs(tasks: [testSuite])
        let screen = ThreadMapper.screen(inputs, now: log.now.addingTimeInterval(0.5))
        #expect(screen.status?.text == "Working")
        #expect(screen.status?.mark == .work)
        #expect(screen.status?.taskID == nil)
        // The model redraws when the second has passed.
        #expect(ThreadMapper.nextChange(inputs, now: log.now.addingTimeInterval(0.5)) == log.now.addingTimeInterval(1))
    }

    @Test func afterAToolResultTheModelRunsAgain() throws {
        var log = try waitingLog()
        try log.run(.shell("c1", "ls"))
        let screen = ThreadMapper.screen(log.inputs(tasks: [testSuite]), now: log.now.addingTimeInterval(5))
        #expect(screen.status?.text == "Working")
    }

    @Test func aMessageTakenIntoTheTurnIsWorkingAndOneWaitingIsNot() throws {
        var log = try waitingLog()
        let seq = try log.userMessage("Also check the lint")
        let queued = ThreadMapper.screen(log.inputs(tasks: [testSuite]), now: log.now.addingTimeInterval(5))
        #expect(queued.status?.text == "Waiting for Test suite")

        try log.add(.inputConsumed(InputConsumed(inputSeq: seq)))
        let taken = ThreadMapper.screen(log.inputs(tasks: [testSuite]), now: log.now.addingTimeInterval(5))
        #expect(taken.status?.text == "Working")
    }

    @Test func aTaskTheAgentIsToldAboutEndingIsWorking() throws {
        var log = try waitingLog()
        let devServer = Log.task("task_2", title: "Dev server", notify: false)
        try log.taskStarted("task_2", title: "Dev server", notify: false, inTurn: false)
        try log.taskEnded("task_2", .stopped, by: .user, durationMs: 3_200)
        let quietEnd = ThreadMapper.screen(log.inputs(tasks: [testSuite, devServer]), now: log.now.addingTimeInterval(5))
        #expect(quietEnd.status?.text == "Waiting for Test suite")

        var told = try waitingLog()
        try told.taskStarted("task_3", title: "Lint", inTurn: false)
        try told.taskEnded("task_3", .exited, exitCode: 0, durationMs: 1_000)
        let screen = ThreadMapper.screen(told.inputs(tasks: [testSuite]), now: told.now.addingTimeInterval(5))
        #expect(screen.status?.text == "Working")
    }

    @Test func withoutATaskItIsToldAboutTheTurnIsWorking() throws {
        let log = try waitingLog()
        let server = Log.task("task_1", title: "Dev server", notify: false)
        let screen = ThreadMapper.screen(log.inputs(tasks: [server]), now: log.now.addingTimeInterval(5))
        #expect(screen.status?.text == "Working")
        #expect(ThreadMapper.nextChange(log.inputs(tasks: [server]), now: log.now) == nil)
    }

    @Test func anOpenMessageIsWriting() throws {
        var log = try waitingLog()
        try log.add(.itemStarted(Item(id: "m2", title: "Message", detail: .agentMessage(text: ""))))
        let screen = ThreadMapper.screen(log.inputs(tasks: [testSuite]), now: log.now.addingTimeInterval(5))
        #expect(screen.status?.text == "Writing")
    }

    @Test func theMarkSaysWhatTheOpenItemIsAndCountsRunningSubagents() throws {
        func status(_ log: ThreadLogBuilder) -> ThreadStatusState? {
            ThreadMapper.screen(log.inputs(tasks: [testSuite]), now: log.now.addingTimeInterval(5)).status
        }
        var log = try waitingLog()
        try log.add(.itemStarted(Item(id: "r1", title: "Thinking", detail: .reasoning(text: ""))))
        #expect(status(log)?.mark == .think)
        #expect(status(log)?.text == "Thinking")

        var edit = ThreadLogBuilder.Call.shell("e1", "edit")
        edit.channel = .files
        try log.begin(edit)
        #expect(status(log)?.mark == .write)

        for i in 1...4 { try log.begin(.subagent("a\(i)", title: "Helper \(i)", prompt: "p")) }
        // A subagent's own call is its helper's work, not the thread's.
        try log.begin(.shell("s1", "ls", agent: "a1"))
        #expect(status(log)?.mark == .write)
        #expect(status(log)?.helpers == 3)

        try log.begin(.shell("c1", "ls"))
        #expect(status(log)?.mark == .work)
        #expect(status(log)?.text == "Running a command")
    }

    @Test func aPendingApprovalComesFirst() throws {
        var log = try waitingLog()
        try log.add(.approvalRequested(ApprovalRequested(
            approvalID: "0193a6c9-0000-7000-8000-000000000001", kind: .deploy, summary: "Deploy?", details: [:])))
        let screen = ThreadMapper.screen(log.inputs(tasks: [testSuite]), now: log.now.addingTimeInterval(5))
        #expect(screen.status?.text == "Needs your decision")
    }

    @Test func severalTasksAreCountedAndTheOldestIsNamed() throws {
        let log = try waitingLog()
        let later = Log.task("task_0", title: "Build", startedAfter: 10)
        let screen = ThreadMapper.screen(log.inputs(tasks: [later, testSuite]), now: log.now.addingTimeInterval(2))
        #expect(screen.status?.text == "Waiting for 2 tasks")
        #expect(screen.status?.taskID == "task_1")
    }

    @Test func aLongTitleIsCut() throws {
        let log = try waitingLog()
        let long = Log.task("task_1", title: "Run the whole end to end suite on Safari")
        let screen = ThreadMapper.screen(log.inputs(tasks: [long]), now: log.now.addingTimeInterval(2))
        #expect(screen.status?.text == "Waiting for Run the whole end to end su…")
    }

    @Test func theSecondLineIsTheLastLineElseNoOutputElseHowLongItIsQuiet() throws {
        let log = try waitingLog()
        let now = log.now.addingTimeInterval(2)
        func line(bytes: Int64, _ sample: TaskSample?) -> StatusLine? {
            let task = Log.task("task_1", bytes: bytes)
            let samples = sample.map { ["task_1": $0] } ?? [:]
            return ThreadMapper.screen(log.inputs(tasks: [task], samples: samples), now: now).status?.line
        }
        #expect(line(bytes: 120, TaskSample(lastLine: "✓ 41 passed", quietSince: now.addingTimeInterval(-600)))
            == .output("✓ 41 passed"))
        #expect(line(bytes: 0, TaskSample(quietSince: now.addingTimeInterval(-600))) == .note("No output yet"))
        #expect(line(bytes: 120, nil) == nil)
        #expect(line(bytes: 120, TaskSample(quietSince: now.addingTimeInterval(-59))) == nil)
        #expect(line(bytes: 120, TaskSample(quietSince: now.addingTimeInterval(-60))) == .note("Quiet for 1m"))
        #expect(line(bytes: 120, TaskSample(quietSince: now.addingTimeInterval(-200))) == .note("Quiet for 3m"))
        #expect(line(bytes: 120, TaskSample(quietSince: now.addingTimeInterval(-7_300))) == .note("Quiet for 2h"))
    }

    @Test func theQuietLineIsRedrawnWhenItWouldChange() throws {
        let log = try waitingLog()
        let now = log.now.addingTimeInterval(2)
        let task = Log.task("task_1", bytes: 120)
        func next(quietFor seconds: TimeInterval) -> TimeInterval? {
            let quiet = now.addingTimeInterval(-seconds)
            let inputs = log.inputs(tasks: [task], samples: ["task_1": TaskSample(quietSince: quiet)])
            return ThreadMapper.nextChange(inputs, now: now)?.timeIntervalSince(quiet)
        }
        #expect(next(quietFor: 30) == 60)
        #expect(next(quietFor: 200) == 240)
        #expect(next(quietFor: 3_590) == 3_600)
        #expect(next(quietFor: 3_700) == 7_200)
    }
}

@Suite("Tasks")
struct TaskRowsTests {
    @Test func everyEndHasItsStatus() {
        #expect(ThreadMapper.taskStatus(.running, exitCode: nil, stoppedBy: nil) == .running)
        #expect(ThreadMapper.taskStatus(.exited, exitCode: 0, stoppedBy: nil) == .finished)
        #expect(ThreadMapper.taskStatus(.exited, exitCode: 1, stoppedBy: nil) == .failed(exitCode: 1))
        #expect(ThreadMapper.taskStatus(.exited, exitCode: nil, stoppedBy: nil) == .failed(exitCode: nil))
        #expect(ThreadMapper.taskStatus(.stopped, exitCode: nil, stoppedBy: .user) == .stopped(by: .user))
        #expect(ThreadMapper.taskStatus(.stopped, exitCode: nil, stoppedBy: .agent) == .stopped(by: .agent))
        #expect(ThreadMapper.taskStatus(.stopped, exitCode: nil, stoppedBy: nil) == .stopped(by: nil))
        #expect(ThreadMapper.taskStatus(.timedOut, exitCode: nil, stoppedBy: nil) == .timedOut)
        #expect(ThreadMapper.taskStatus(.lost, exitCode: nil, stoppedBy: nil) == .lost)
        #expect(ThreadMapper.taskStatus("paused_forever", exitCode: nil, stoppedBy: nil) == .stopped(by: nil))
    }

    @Test func durationsHaveATenthUnderTenSecondsAndHoursPastOne() {
        #expect(ThreadMapper.taskDuration(400) == "0.4s")
        #expect(ThreadMapper.taskDuration(5_000) == "5.0s")
        #expect(ThreadMapper.taskDuration(9_960) == "9.9s")
        #expect(ThreadMapper.taskDuration(42_000) == "42s")
        #expect(ThreadMapper.taskDuration(223_706) == "3m 43s")
        #expect(ThreadMapper.taskDuration(3_600_000) == "1h")
        #expect(ThreadMapper.taskDuration(3_720_000) == "1h 2m")
    }

    @Test func runningOldestFirstEndedNewestFirst() {
        let stoppedEnd = TaskEnded(taskID: "s", status: .stopped, stoppedBy: .user, durationMs: 3_200)
        let tasks = [
            Log.task("r2", title: "Dev server", notify: false, startedAfter: 50, bytes: 900),
            Log.task("e1", state: .exited, exitCode: 0, startedAfter: 0, ranFor: 5),
            Log.task("r1", startedAfter: 10),
            Log.task("s", title: "Watcher", state: .stopped, startedAfter: 20, ranFor: 3.2, end: stoppedEnd),
            Log.task("l", state: .lost, startedAfter: 1, ranFor: 0),
            Log.task("f", state: .exited, exitCode: 2, startedAfter: 2, ranFor: 223.706),
        ]
        let sample = TaskSample(activity: [0, 0.4], lastLine: "GET / 200", lastOutputAt: Log.start, quietSince: Log.start)
        let state = ThreadMapper.tasks(Log().inputs(tasks: tasks, samples: ["r2": sample, "e1": sample]))

        #expect(state.running.map(\.id) == ["r1", "r2"])
        #expect(state.ended.map(\.id) == ["f", "s", "e1", "l"])
        #expect(state.ended.map(\.status) == [.failed(exitCode: 2), .stopped(by: .user), .finished, .lost])
        #expect(state.ended.map(\.durationText) == ["3m 43s", "3.2s", "5.0s", nil])
        #expect(state.running.map(\.durationText) == [nil, nil])
        // Samples are for running tasks only.
        #expect(state.running[1].activity == [0, 0.4])
        #expect(state.running[1].lastLine == "GET / 200")
        #expect(state.running[1].lastOutputAt == Log.start)
        #expect(state.running[1].outputBytes == 900)
        #expect(!state.running[1].notifies)
        #expect(state.ended[2].activity.isEmpty)
        #expect(state.task("s")?.statusText == "You stopped it · 3.2s")
    }

    @Test func tasksAreReachableOnlyOnAnActiveThreadOnline() {
        let log = Log()
        func reach(_ state: ThreadState, _ connection: ConnectionState) -> TaskReach {
            ThreadMapper.tasks(log.inputs(thread: Log.thread(state: state), connection: connection)).reach
        }
        #expect(reach(.active, .live) == .live)
        #expect(reach(.active, .connecting) == .live)
        #expect(reach(.active, .offline) == .offline)
        #expect(reach(.warm, .live) == .asleep)
        #expect(reach(.cold, .offline) == .asleep)
        #expect(reach(.waking, .live) == .asleep)
        #expect(ThreadMapper.tasks(log.inputs(thread: nil)).reach == .asleep)
    }

    @Test func aPausedMachineKeepsItsTasksAndAShutDownOneTookThemWithIt() {
        let log = Log()
        let tasks = [Log.task("r"), Log.task("e", state: .exited, exitCode: 0)]
        func shown(_ state: ThreadState) -> TasksState {
            ThreadMapper.tasks(log.inputs(thread: Log.thread(state: state), tasks: tasks))
        }
        #expect(shown(.warm).running.map(\.id) == ["r"])
        // Nothing of a machine that is gone is shown as running; what had
        // ended stays.
        #expect(shown(.cold).running.isEmpty)
        #expect(shown(.cold).ended.map(\.id) == ["e"])
        #expect(shown(.failed).running.isEmpty)
    }
}

@Suite("Tasks in the timeline")
struct TaskMomentTests {
    @Test func aTaskWithNoStepSaysItStartedAndEveryEndIsALine() throws {
        var log = Log()
        try log.taskStarted("task_2", title: "Dev server", notify: false, inTurn: false)
        try log.taskEnded("task_2", .stopped, by: .user, durationMs: 3_200)
        let screen = ThreadMapper.screen(log.inputs(), now: log.now)
        #expect(screen.moments == [
            TaskMomentState(id: "event:1", taskID: "task_2", title: "Dev server", kind: .started, durationText: nil),
            TaskMomentState(
                id: "event:2", taskID: "task_2", title: "Dev server", kind: .ended(.stopped(by: .user)),
                durationText: "3.2s"),
        ])
        #expect(screen.moments.map(\.text) == ["Started Dev server", "You stopped Dev server · 3.2s"])
    }

    @Test func eachEndReadsAsTheSpecSays() throws {
        var log = Log()
        try log.taskStarted("t1", title: "Test suite", item: "toolu_1")
        try log.taskEnded("t1", .exited, exitCode: 1, durationMs: 223_706)
        try log.taskStarted("t2", title: "Test suite", item: "toolu_2")
        try log.taskEnded("t2", .exited, exitCode: 0, durationMs: 5_000)
        try log.taskStarted("t3", title: "Watcher", item: "toolu_3")
        try log.taskEnded("t3", .stopped, by: .agent, durationMs: 1_198_000)
        try log.taskStarted("t4", title: "Soak", item: "toolu_4")
        try log.taskEnded("t4", .timedOut, durationMs: 3_600_000)
        try log.taskStarted("t5", title: "Server", item: "toolu_5")
        try log.taskEnded("t5", .lost, durationMs: 0)
        let screen = ThreadMapper.screen(log.inputs(), now: log.now)
        #expect(screen.moments.map(\.text) == [
            "Test suite failed · exit 1 · 3m 43s",
            "Test suite finished · 5.0s",
            "The agent stopped Watcher · 19m 58s",
            "Soak ran out of time · 1h",
            "Server was lost with its machine",
        ])
    }

    @Test func anEndWhoseStartIsNotHeldTakesItsTitleFromTheList() throws {
        var log = Log()
        try log.taskEnded("task_1", .exited, exitCode: 0, durationMs: 5_000)
        try log.taskEnded("task_9", .exited, exitCode: 0, durationMs: 5_000)
        let screen = ThreadMapper.screen(
            log.inputs(tasks: [Log.task("task_1", title: "Test suite", state: .exited, exitCode: 0)]), now: log.now)
        #expect(screen.moments.map(\.title) == ["Test suite", "A task"])
    }

    @Test func aSecondEndAddsNoLine() throws {
        var log = Log()
        try log.taskStarted("task_1", title: "Test suite", item: "toolu_1")
        try log.taskEnded("task_1", .exited, exitCode: 0, durationMs: 5_000)
        try log.taskEnded("task_1", .lost, durationMs: 0)
        let screen = ThreadMapper.screen(log.inputs(), now: log.now)
        #expect(screen.moments.map(\.text) == ["Test suite finished · 5.0s"])
        #expect(Set(screen.entries.map(\.id)).count == screen.entries.count)
    }

    @Test func aLineInsideARunFollowsItsCardInsteadOfCuttingIt() throws {
        var log = Log()
        try log.startTurn()
        try log.taskStarted("task_2", title: "Dev server", notify: false, inTurn: false)
        try log.run(.shell("c1", "ls"))
        try log.taskEnded("task_2", .stopped, by: .agent, durationMs: 60_000)
        try log.run(.shell("c2", "pwd"))
        try log.say("m1", "Done.")
        let screen = ThreadMapper.screen(log.inputs(), now: log.now)
        #expect(screen.kinds == ["user", "task", "steps", "task", "text"])
        #expect(screen.stepsCards.map { $0.steps.map(\.id) } == [["c1", "c2"]])
    }
}

@Suite("Threads an agent started")
struct StartedThreadTests {
    static let childID: UUIDString = "0193b7d1-2c40-7a1e-9b22-6d7e8f9a0b12"
    static let parentID: UUIDString = "0193b7d1-2c40-7a1e-9b22-6d7e8f9a0b99"

    @Test func aStartedThreadShowsItsRowAsTheListDoes() throws {
        var log = Log()
        try log.add(.threadSpawned(ThreadSpawned(threadID: Self.childID, title: "Upgrade the date library")))
        let me = Log.thread()
        let child = Log.thread(Self.childID, title: "Upgrade the date library", state: .active, parent: Log.threadID)
        let screen = ThreadMapper.screen(log.inputs(thread: me, threads: [me, child]), now: Log.start)
        guard case .startedThread(let started) = try #require(screen.entries.first) else {
            Issue.record("not a started thread")
            return
        }
        #expect(started.id == "event:1")
        #expect(started.threadID == Self.childID.rawValue)
        #expect(started.title == "Upgrade the date library")
        let row = ThreadMapper.rows([me, child], needsDecision: [], now: Log.start).first { $0.id == Self.childID.rawValue }
        #expect(started.row == row)
        #expect(started.row?.origin == "Fix flaky login test")
        #expect(started.row?.mark == .work)
    }

    @Test func theCallThatStartedAThreadIsNotAlsoAStep() throws {
        var log = Log()
        try log.startTurn()
        try log.run(.shell("c1", "ls"))
        try log.run(.startThread("c2", title: "Upgrade the date library"))
        try log.add(.threadSpawned(ThreadSpawned(threadID: Self.childID, title: "Upgrade the date library", itemID: "c2")))
        // One that failed started nothing: its step stays, to say so.
        try log.run(.startThread("c3", title: "Another"))
        let screen = ThreadMapper.screen(log.inputs(), now: log.now)
        #expect(screen.entries.map { entry -> String in
            switch entry {
            case .userMessage: "user"
            case .steps: "steps"
            case .startedThread: "started"
            default: "other"
            }
        } == ["user", "steps", "started", "steps"])
        #expect(screen.stepsCards.map { $0.steps.map(\.id) } == [["c1"], ["c3"]])
    }

    @Test func aStartedThreadThatIsGoneHasNoRow() throws {
        var log = Log()
        try log.add(.threadSpawned(ThreadSpawned(threadID: Self.childID, title: "Upgrade the date library")))
        let screen = ThreadMapper.screen(log.inputs(), now: Log.start)
        guard case .startedThread(let started) = try #require(screen.entries.first) else {
            Issue.record("not a started thread")
            return
        }
        #expect(started.title == "Upgrade the date library")
        #expect(started.row == nil)
        #expect(started.archived == false)
    }

    @Test func aStartedThreadThatWasArchivedSaysSo() throws {
        var log = Log()
        try log.add(.threadSpawned(ThreadSpawned(threadID: Self.childID, title: "Upgrade the date library")))
        let me = Log.thread()
        var child = Log.thread(Self.childID, title: "Upgrade the date library", state: .warm, parent: Log.threadID)
        child.archived = true
        let screen = ThreadMapper.screen(log.inputs(thread: me, threads: [me, child]), now: Log.start)
        guard case .startedThread(let started) = try #require(screen.entries.first) else {
            Issue.record("not a started thread")
            return
        }
        #expect(started.row == nil)
        #expect(started.archived)
    }

    @Test func aTriggerFromAThreadShowsOnlyThePromptTheAgentWrote() throws {
        var log = Log()
        try log.add(.triggerReceived(TriggerReceived(
            triggerID: "thread:1", source: .thread,
            text: "This thread was started by the agent working in the thread \"Fix flaky login test\". Your task:\n\nUpgrade date-fns to version 4.\n\nOpen a pull request.",
            summary: "Started by \"Fix flaky login test\"", ref: ["parent_thread_id": .string(Self.parentID.rawValue)])),
            inTurn: false)
        try log.add(.triggerReceived(TriggerReceived(
            triggerID: "ci:1", source: .githubCI, text: "CI failed.\n\nFix it.", summary: "CI failed")), inTurn: false)
        let screen = ThreadMapper.screen(log.inputs(), now: Log.start)
        let triggers = screen.entries.compactMap { if case .trigger(let t) = $0 { t } else { nil } }
        #expect(triggers.map(\.source) == ["Thread", "CI"])
        #expect(triggers.map(\.summary) == ["Started by \"Fix flaky login test\"", "CI failed"])
        #expect(triggers.map(\.prompt) == ["Upgrade date-fns to version 4.\n\nOpen a pull request.", "CI failed.\n\nFix it."])
    }

    @Test func aChildShowsWhereItCameFromWhileItsParentIsListed() {
        let parent = Log.thread(Self.parentID, title: "Fix flaky login test", state: .warm)
        let me = Log.thread(title: "Upgrade the date library", parent: Self.parentID, activeAt: Log.start.addingTimeInterval(5))
        let screen = ThreadMapper.screen(Log().inputs(thread: me, threads: [me, parent]), now: Log.start)
        #expect(screen.origin == ThreadOriginState(
            threadID: Self.parentID.rawValue, title: "Fix flaky login test", mark: .rest))
        let rows = ThreadMapper.rows([parent, me], needsDecision: [], now: Log.start)
        #expect(rows.map(\.id) == [Log.threadID.rawValue, Self.parentID.rawValue])
        #expect(rows.map(\.origin) == ["Fix flaky login test", nil])

        // The parent is gone (deleted, or archived and not shown).
        let archived = Log.thread(Self.parentID, title: "Fix flaky login test", state: .warm)
        var hidden = archived
        hidden.archived = true
        for list in [[me], [me, hidden]] {
            #expect(ThreadMapper.screen(Log().inputs(thread: me, threads: list), now: Log.start).origin == nil)
            #expect(ThreadMapper.rows(list, needsDecision: [], now: Log.start).first?.origin == nil)
        }
    }

    @Test func theOriginTakesTheParentsMarkAsTheListShowsIt() {
        let parent = Log.thread(Self.parentID, title: "Fix flaky login test", state: .active)
        let me = Log.thread(title: "Upgrade", parent: Self.parentID)
        let screen = ThreadMapper.screen(
            Log().inputs(thread: me, threads: [me, parent]).with(needsDecision: [Self.parentID.rawValue]), now: Log.start)
        #expect(screen.origin?.mark == .ask)
    }
}

private extension ThreadInputs {
    func with(needsDecision: Set<String>) -> ThreadInputs {
        var copy = self
        copy.needsDecision = needsDecision
        return copy
    }
}

@Suite("A thread with no background work")
struct NoBackgroundWorkTests {
    /// What the mapper drew before background work: written out by hand
    /// from the rules it had then.
    @Test func mapsExactlyAsBefore() throws {
        var log = Log()
        try log.startTurn("Fix the test")
        try log.think("r1", "Look at the test first.")
        try log.say("m1", "Let me look.")
        try log.run(.shell("c1", "npm test"), output: "1 failed")
        try log.run(.shell("c2", "git diff"), output: "")
        let open = ThreadMapper.screen(log.inputs(), now: log.now.addingTimeInterval(30))

        let steps = [
            StepState(
                id: "c1", title: "npm test", status: .ok, detail: "npm test", output: "1 failed",
                outputTruncated: false, durationText: "200ms", exitCode: nil, terminalID: nil, tool: "bash", category: .terminal),
            StepState(
                id: "c2", title: "git diff", status: .ok, detail: "git diff", output: nil,
                outputTruncated: false, durationText: "200ms", exitCode: nil, terminalID: nil, tool: "bash", category: .terminal),
        ]
        let expected: [TimelineEntry] = [
            .userMessage(UserMessageState(id: "1", text: "Fix the test", isSteer: false, fate: .taken)),
            .reasoning(ReasoningState(id: "r1", text: "Look at the test first.", streaming: false, durationText: "1s")),
            .agentText(AgentTextState(id: "m1", text: "Let me look.", streaming: false)),
            .steps(StepsState(id: "item:c1", steps: steps)),
        ]
        #expect(open.entries == expected)
        #expect(open.status == ThreadStatusState(
            tone: .agent, mark: .work, text: "Working", since: log.turnStartedAt.map { Timestamp($0).date }))
        #expect(open.tasks == .none)
        #expect(open.origin == nil)
        #expect(ThreadMapper.nextChange(log.inputs(), now: log.now.addingTimeInterval(30)) == nil)

        try log.say("m2", "Fixed.")
        try log.endTurn()
        let done = ThreadMapper.screen(log.inputs(), now: log.now)
        #expect(Array(done.entries.suffix(2)) == [
            .agentText(AgentTextState(id: "m2", text: "Fixed.", streaming: false)),
            .turnEnd(TurnEndState(id: "13", outcome: .completed, detail: "1s")),
        ])
        #expect(done.status == ThreadStatusState(tone: .done, mark: .done, text: "Done", since: nil))
        #expect(done.tasks == .none)
    }
}

@Suite("Folded work groups")
struct WorkSummaryTests {
    @Test func onlySuccessfulWorkReadsAsDone() {
        #expect([StepStatus.ok, .ok].workSummary == "Done")
        #expect([StepStatus.interrupted].workSummary == "1 interrupted")
        #expect([StepStatus.ok, .interrupted, .error, .ok].workSummary == "1 failed · 1 interrupted")
    }

    @Test func runningDoesNotHideFailures() {
        let work: [StepStatus] = [.ok, .running, .error, .running, .interrupted]
        #expect(work.workSummary == "2 running · 1 failed · 1 interrupted")
    }
}

@Suite("Reading a turn")
struct ThreadCompositionTests {
    @Test func progressAndRetriesStayUnderOneDisclosure() throws {
        var log = Log()
        try log.startTurn("Build a sample page")
        try log.think("t1", "Inspect the directory")
        try log.run(.shell("s1", "pwd && ls -la"))
        try log.think("t2", "Write the files")
        for (id, path) in [("w1", "/site/a.html"), ("w2", "/site/b.css"), ("w3", "/site/a.html")] {
            try log.run(Log.Call(id: id, title: path, tool: "write", channel: .files, input: ["path": .string(path)]))
        }
        try log.say("update", "Checking the result.")
        try log.run(Log.Call(id: "b1", title: "Open", tool: "browser_open", channel: .browser,
                             input: ["url": "http://localhost:8080/site/"]))
        try log.run(Log.Call(id: "b2", title: "Capture", tool: "browser_screenshot", channel: .browser, input: [:]))
        try log.run(.shell("s2", "echo finished"))
        try log.say("answer", "The page is ready.")
        try log.endTurn()

        let entries = ThreadMapper.screen(log.inputs(), now: log.now).entries
        let lines = ThreadLine.compose(entries)
        guard lines.count == 3, case .event(.userMessage) = lines[0],
              case .work(let work) = lines[1], case .event(.agentText(let response)) = lines[2] else {
            Issue.record("Expected request, activity, answer")
            return
        }
        #expect(work.id == entries[1].id)
        #expect(work.notes.map(\.id) == ["thought:t1", "thought:t2", "update:update"])
        #expect(work.categories[.files]?.map(\.id) == ["w1", "w2", "w3"])
        #expect(work.categories[.terminal]?.map(\.number) == [1, 7])
        #expect(work.categories[.browser]?.map(\.number) == [5, 6])
        #expect(work.calls.first?.step.detail == "pwd && ls -la")
        #expect(work.detail == "1s")
        #expect(response.id == "answer")
    }

    @Test func machineRestEventsCoalesceWithoutHidingOtherNotices() {
        func quiet(_ id: String, rest: Bool = true) -> TimelineEntry {
            .quiet(QuietState(id: id, text: id, mono: false, isMachineRest: rest))
        }
        let lines = ThreadLine.compose([quiet("pause"), quiet("again"), quiet("push", rest: false),
                                        quiet("pause2"), quiet("shutdown")])
        #expect(lines.map(\.id) == ["quiet:again", "quiet:push", "quiet:shutdown"])
    }

    @Test func aFailedTurnNeverDisappearsAndTheLastMessageStaysVisible() throws {
        var log = Log()
        try log.startTurn()
        try log.run(.shell("s", "pwd"))
        try log.say("note", "I need your input")
        let entries = ThreadMapper.screen(log.inputs(), now: log.now).entries
        let end = TimelineEntry.turnEnd(TurnEndState(id: "e", outcome: .failed(message: "Timeout"), detail: nil))
        let lines = ThreadLine.compose(entries + [end])
        #expect(lines.suffix(2).map(\.id) == ["text:note", "turnEnd:e"])
    }

    @Test func mixedOutcomesAndInterveningEventsStayVisible() throws {
        var log = Log()
        try log.startTurn()
        try log.run(.shell("s", "echo browser_screenshot"))
        try log.run(.subagent("a", title: "Research", prompt: "Read documentation"))
        try log.begin(.shell("r", "ls"))
        let lines = ThreadLine.compose(ThreadMapper.screen(log.inputs(), now: log.now).entries)
        guard lines.count == 4, case .work(let first) = lines[1],
              case .event(.agents) = lines[2], case .work(let last) = lines[3] else {
            Issue.record("An agent must have its own destination")
            return
        }
        #expect(first.categories[.terminal]?.first?.id == "s")
        #expect(last.calls.map(\.step.status) == [.running])
    }
}

@Suite("Activity preview")
struct ActivityPreviewTests {
    @Test func longListsKeepExceptionsAndOpenDetailsInSequence() throws {
        var log = Log()
        try log.startTurn()
        for index in 1...10 { try log.run(.shell(String(index), "pwd")) }
        let entries = ThreadMapper.screen(log.inputs(), now: log.now).entries
        var steps = WorkSequence(id: "history", entries: entries[...]).calls.map(\.step)
        steps[1].status = .error
        steps[3].status = .running
        steps[6].status = .interrupted
        let calls = WorkSequence(id: "retries", entries: [.steps(StepsState(id: "s", steps: steps))]).calls
        let preview = WorkSequence.Call.preview(calls, keeping: ["5"])
        #expect(preview.map(\.number) == [1, 2, 4, 5, 7, 9, 10])
        let short = Array(calls.prefix(5))
        #expect(WorkSequence.Call.preview(short, keeping: []) == short)
    }
}
