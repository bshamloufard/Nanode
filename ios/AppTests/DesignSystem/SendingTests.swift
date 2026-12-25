import NanodeProto
import Testing

/// Answers when the test says so.
@MainActor
private final class Answer<Value: Sendable> {
    private var waiting: CheckedContinuation<Value, Never>?
    var isAsked: Bool { waiting != nil }

    func ask() async -> Value { await withCheckedContinuation { waiting = $0 } }
    func give(_ value: Value) {
        waiting?.resume(returning: value)
        waiting = nil
    }
}

@Suite("Sending what was typed")
@MainActor
struct SendingTests {
    private let sending = Sending()
    private let answer = Answer<String?>()

    @Test func aRefusalIsShownUntilTheNextSend() async throws {
        var taken = 0
        sending.send(answer.ask) { taken += 1 }
        #expect(sending.isSending)
        try await waitFor("the call") { answer.isAsked }
        answer.give("No.")
        try await waitFor("the refusal") { !sending.isSending }
        #expect(sending.problem == "No.")
        sending.send(answer.ask) { taken += 1 }
        #expect(sending.problem == nil)
        try await waitFor("the call") { answer.isAsked }
        answer.give(nil)
        try await waitFor("the end") { taken == 1 }
        #expect(!sending.isSending)
        #expect(sending.problem == nil)
    }

    @Test func oneAtATime() async throws {
        var calls = 0
        sending.send {
            calls += 1
            return await answer.ask()
        }
        sending.send {
            calls += 1
            return nil
        }
        try await waitFor("the call") { answer.isAsked }
        answer.give(nil)
        try await waitFor("the end") { !sending.isSending }
        #expect(calls == 1)
    }

    /// Deleting the account: the app signs out, and until its page is gone
    /// it says it is sending.
    @Test func whatEndsTheSessionStaysSendingOnceTaken() async throws {
        var taken = false
        sending.send(ends: true, answer.ask) { taken = true }
        try await waitFor("the call") { answer.isAsked }
        answer.give(nil)
        try await waitFor("the end") { taken }
        #expect(sending.isSending)
    }

    @Test func whatEndsTheSessionCanBeTriedAgainWhenRefused() async throws {
        sending.send(ends: true, answer.ask)
        try await waitFor("the call") { answer.isAsked }
        answer.give("No.")
        try await waitFor("the refusal") { !sending.isSending }
        #expect(sending.problem == "No.")
    }
}

@Suite("Stopping a task")
@MainActor
struct TaskStoppingTests {
    private let stopper = TaskStopping()
    private let answer = Answer<TaskProblem?>()

    @Test func takenItGoesOnStoppingUntilTheTaskEnds() async throws {
        stopper.stop(answer.ask)
        #expect(stopper.isStopping)
        #expect(stopper.taps == 1)
        try await waitFor("the call") { answer.isAsked }
        answer.give(nil)
        try await Task.sleep(for: .milliseconds(20))
        #expect(stopper.isStopping)
        stopper.ended()
        #expect(!stopper.isStopping)
    }

    @Test func refusedItSaysWhyUntilTheNextTap() async throws {
        stopper.stop(answer.ask)
        try await waitFor("the call") { answer.isAsked }
        let problem = TaskProblem.other("No.")
        answer.give(problem)
        try await waitFor("the refusal") { !stopper.isStopping }
        #expect(stopper.problem == problem)
        stopper.stop(answer.ask)
        #expect(stopper.problem == nil)
        #expect(stopper.taps == 2)
        try await waitFor("the call") { answer.isAsked }
        answer.give(nil)
    }
}
