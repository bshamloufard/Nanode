import NanodeProto
import Testing

@testable import NanodeClient

/// Which rows of the outbox may go, and when: no engine, no clock.
@Suite struct OutboxTests {
    private let a = UUIDString.random()
    private let b = UUIDString.random()

    private func message(_ id: String, in thread: UUIDString) -> OutboxRow {
        OutboxRow(
            clientMsgID: id, threadID: thread, kind: .message(NewMessage(clientMsgID: id, text: id)), createdAt: t0)
    }

    private func creation(_ id: String, of thread: UUIDString) -> OutboxRow {
        OutboxRow(
            clientMsgID: id, threadID: thread, kind: .createThread(CreateThreadRequest(id: thread)), createdAt: t0)
    }

    private func outbox(_ rows: OutboxRow...) -> Outbox {
        var outbox = Outbox()
        for row in rows { outbox.append(row) }
        return outbox
    }

    private func due(_ outbox: Outbox, at now: Duration = .zero, canSendMessages: Bool = true) -> [String] {
        outbox.due(at: now, canSendMessages: canSendMessages).rows.map(\.clientMsgID)
    }

    @Test func aThreadsMessagesGoOneAtATimeAndThreadsDoNotWaitForEachOther() {
        var outbox = outbox(message("a1", in: a), message("a2", in: a), message("b1", in: b))
        #expect(due(outbox) == ["a1", "b1"])
        outbox.wentOut("a1", by: .http)
        #expect(due(outbox) == ["b1"])
        outbox.remove("a1")
        #expect(due(outbox) == ["a2", "b1"])
    }

    @Test func aCreationGoesBeforeItsMessagesAndWithNoSocket() {
        var outbox = outbox(creation("new", of: a), message("a1", in: a), message("b1", in: b))
        #expect(due(outbox, canSendMessages: false) == ["new"])
        outbox.wentOut("new", by: .create)
        #expect(due(outbox) == ["b1"])
        #expect(outbox.isCreating(a) && !outbox.isCreating(b))
    }

    @Test func aFailedMessageLetsTheNextPastAndAFailedCreationDoesNot() {
        let failed = OutboxRow.State.failed(code: .invalidRequest, message: "no")
        var outbox = outbox(message("a1", in: a), message("a2", in: a), creation("new", of: b), message("b1", in: b))
        _ = outbox.setState("a1", failed)
        _ = outbox.setState("new", failed)
        #expect(due(outbox) == ["a2"])
    }

    @Test func aRowThatWaitsHoldsItsThreadAndSaysWhenToLookAgain() {
        var outbox = outbox(message("a1", in: a), message("a2", in: a), message("b1", in: b))
        #expect(outbox.countFailure("a1") == 0 && outbox.countFailure("a1") == 1)
        outbox.hold("a1", until: .seconds(4))
        outbox.hold("b1", until: .seconds(2))
        #expect(due(outbox).isEmpty)
        #expect(outbox.due(at: .zero, canSendMessages: true).wake == .seconds(2))
        #expect(due(outbox, at: .seconds(4)) == ["a1", "b1"])
        outbox.forgetFailures("a1")
        #expect(due(outbox) == ["a1"])
        #expect(outbox.countFailure("a1") == 0)
    }

    @Test func losingTheSocketBringsBackOnlyWhatWentOnIt() {
        var outbox = outbox(message("a1", in: a), message("b1", in: b))
        outbox.wentOut("a1", by: .socket(attempt: 1))
        outbox.wentOut("b1", by: .http)
        #expect(outbox.socketLost() == ["a1"])
        #expect(due(outbox) == ["a1"])
        #expect(outbox.route(of: "b1") == .http)
    }
}
