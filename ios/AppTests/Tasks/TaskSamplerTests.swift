import Foundation
import NanodeClient
import NanodeProto
import Testing

@Suite("Task sampling")
struct TaskSamplerTests {
    let t0 = Date(timeIntervalSince1970: 1_800_000_000)

    func info(_ id: String, bytes: Int64, state: TaskState = .running) -> TaskInfo {
        TaskInfo(
            taskID: id, title: id, command: "npm test", state: state, notify: true,
            startedAt: Timestamp(t0), outputBytes: bytes)
    }

    @Test func theFirstReadingIsOnlyABaseline() {
        var sampler = TaskSampler()
        let grew = sampler.record([info("a", bytes: 0), info("b", bytes: 500)], at: t0)
        #expect(sampler.samples["a"]?.activity == [])
        #expect(sampler.samples["a"]?.lastOutputAt == nil)
        #expect(sampler.samples["a"]?.quietSince == t0)
        // A task that has written something gets its tail read once.
        #expect(grew == ["b"])
    }

    @Test func eachReadingAddsABarAndKeepsTheLastFive() {
        var sampler = TaskSampler()
        var bytes: Int64 = 0
        sampler.record([info("a", bytes: bytes)], at: t0)
        for i in 1...7 {
            bytes += i.isMultiple(of: 2) ? 0 : 2_000
            sampler.record([info("a", bytes: bytes)], at: t0.addingTimeInterval(Double(i) * 2))
        }
        let sample = sampler.samples["a"]
        #expect(sample?.activity.count == 5)
        #expect(sample?.activity.map { $0 > 0 } == [true, false, true, false, true])
        #expect(sample?.lastOutputAt == t0.addingTimeInterval(14))
        #expect(sample?.quietSince == t0.addingTimeInterval(14))
    }

    @Test func growthIsReportedForTheTailToBeRead() {
        var sampler = TaskSampler()
        sampler.record([info("a", bytes: 10), info("b", bytes: 10)], at: t0)
        let grew = sampler.record([info("a", bytes: 10), info("b", bytes: 90)], at: t0.addingTimeInterval(2))
        #expect(grew == ["b"])
        #expect(sampler.samples["a"]?.activity == [0])
        #expect(sampler.samples["a"]?.quietSince == t0)
    }

    @Test func aTrickleAndAFloodBothRead() {
        #expect(TaskSampler.activity(bytes: 0, seconds: 2) == 0)
        #expect(TaskSampler.activity(bytes: -5, seconds: 2) == 0)
        let trickle = TaskSampler.activity(bytes: 2, seconds: 2)
        let lines = TaskSampler.activity(bytes: 200, seconds: 2)
        let busy = TaskSampler.activity(bytes: 20_000, seconds: 2)
        let flood = TaskSampler.activity(bytes: 2_000_000, seconds: 2)
        #expect(abs(trickle - 0.1926) < 0.001)
        #expect(abs(lines - 0.4339) < 0.001)
        #expect(abs(busy - 0.7167) < 0.001)
        #expect(flood == 1)
        #expect(TaskSampler.activity(bytes: 50_000_000, seconds: 2) == 1)
        // A reading right after another does not make a few bytes a flood.
        #expect(TaskSampler.activity(bytes: 100, seconds: 0.01) == TaskSampler.activity(bytes: 100, seconds: 0.5))
    }

    @Test func readingsSlowAfterThreeWithNoChangeAndSpeedUpOnOne() {
        var sampler = TaskSampler()
        var at = t0
        func read(_ bytes: Int64) -> TimeInterval {
            sampler.record([info("a", bytes: bytes)], at: at)
            at = at.addingTimeInterval(sampler.delay)
            return sampler.delay
        }
        #expect(read(0) == 2)  // a task appeared: a change
        #expect(read(0) == 2)
        #expect(read(0) == 2)
        #expect(read(0) == 5)  // three readings with no change
        #expect(read(0) == 5)
        #expect(read(40) == 2)  // it wrote
        sampler.record([], at: at)
        #expect(sampler.delay == 2)  // a task ended: a change
    }

    @Test func failuresBackOffAndASuccessEndsIt() {
        var sampler = TaskSampler()
        var waits: [TimeInterval] = []
        for _ in 1...5 {
            sampler.failed()
            waits.append(sampler.delay)
        }
        #expect(waits == [5, 10, 20, 30, 30])
        sampler.record([info("a", bytes: 0)], at: t0)
        #expect(sampler.delay == 2)
    }

    @Test func anEndedTaskIsDropped() {
        var sampler = TaskSampler()
        sampler.record([info("a", bytes: 0), info("b", bytes: 0)], at: t0)
        sampler.record([info("a", bytes: 0), info("b", bytes: 10, state: .exited)], at: t0.addingTimeInterval(2))
        #expect(Set(sampler.samples.keys) == ["a"])
    }

    @Test func aTailWithNoVisibleLineKeepsTheLastOne() {
        var sampler = TaskSampler()
        sampler.record([info("a", bytes: 10)], at: t0)
        sampler.setLastLine("✓ 41 passed", for: "a")
        sampler.setLastLine(nil, for: "a")
        #expect(sampler.samples["a"]?.lastLine == "✓ 41 passed")
        sampler.setLastLine("stray", for: "gone")
        #expect(sampler.samples["gone"] == nil)
    }
}

@Suite("Task route refusals")
struct TaskProblemTests {
    @Test func eachRefusalHasItsProblem() {
        func problem(_ status: Int, _ code: ErrorCode, _ message: String = "") -> TaskProblem {
            TaskProblem(APIError(status: status, code: code, message: message))
        }
        #expect(problem(409, .threadNotActive) == .asleep)
        #expect(problem(404, .notFound) == .gone)
        #expect(problem(503, .unavailable) == .unavailable)
        #expect(problem(0, .clientNetwork, "Cannot reach the server.") == .offline)
        #expect(problem(500, .internal, "Something broke.") == .other("Something broke."))
        #expect(problem(500, .internal) == .other("internal"))
        #expect(TaskProblem(CancellationError()) == .other("Something went wrong. Try again."))
    }

    @Test func anOutputPageSaysHowTheTaskStands() {
        let output = TaskOutput(
            taskID: "t", text: "GET / 200\n", offset: 0, nextOffset: 10, totalBytes: 10, state: .stopped)
        let page = TaskOutputPage(output, stoppedBy: .user)
        #expect(
            page
                == TaskOutputPage(
                    text: "GET / 200\n", offset: 0, nextOffset: 10, totalBytes: 10, status: .stopped(by: .user)))
        let failed = TaskOutput(
            taskID: "t", text: "", offset: 4, nextOffset: 4, totalBytes: 4, state: .exited, exitCode: 2)
        #expect(TaskOutputPage(failed, stoppedBy: nil).status == .failed(exitCode: 2))
    }
}
