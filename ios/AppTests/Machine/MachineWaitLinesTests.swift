import Foundation
import NanodeProto
import NanodeSync
import Testing

// A thread waiting for the provider: the header says so, the timeline
// does not repeat each attempt (data-model.md, Thread lifecycle).

private extension ThreadScreenState {
    /// What the machine's landmarks and the notices say, in order.
    var lines: [String] {
        entries.compactMap {
            switch $0 {
            case .landmark(let l): if case .machine(let text) = l.kind { text } else { nil }
            case .notice(let n): n.text
            default: nil
            }
        }
    }
}

@Suite("Waiting for a machine")
struct MachineWaitLinesTests {
    @Test func attemptsAgainstAFullProviderLeaveNoLines() throws {
        var log = Log()
        try log.userMessage("Create me a simple snake game")
        for _ in 0..<4 {
            try log.add(.threadState(ThreadStateChanged(state: .waking, reason: .capacity)), inTurn: false)
            try log.add(
                .threadState(
                    ThreadStateChanged(
                        state: .cold, reason: .capacity, detail: "The sandbox provider has no machine free.")),
                inTurn: false)
        }
        try log.add(
            .notice(Notice(level: .info, code: .providerBusy, message: "The sandbox provider has no machine free.")),
            inTurn: false)
        try log.add(.threadState(ThreadStateChanged(state: .waking, reason: .capacity)), inTurn: false)

        let screen = ThreadMapper.screen(log.inputs(), now: log.now)

        #expect(screen.lines.isEmpty, "\(screen.lines)")
    }

    @Test func aMachineGivenUpForAnotherThreadSaysSo() throws {
        var log = Log()
        try log.add(.threadState(ThreadStateChanged(state: .warm, reason: .idle)), inTurn: false)
        try log.add(.threadState(ThreadStateChanged(state: .archiving, reason: .makeRoom)), inTurn: false)
        try log.add(.threadState(ThreadStateChanged(state: .cold, reason: .makeRoom)), inTurn: false)
        try log.add(.threadState(ThreadStateChanged(state: .cold, reason: .aged)), inTurn: false)

        let screen = ThreadMapper.screen(log.inputs(), now: log.now)

        #expect(
            screen.lines == [
                "Machine paused",
                "Machine shut down for another thread · work saved",
                "Machine shut down · work saved",
            ])
    }

    @Test func waitingTooLongStillFailsWithItsReason() throws {
        var log = Log()
        try log.add(
            .threadState(
                ThreadStateChanged(
                    state: .failed, reason: .capacity, detail: "The sandbox provider had no machine free for an hour.")),
            inTurn: false)

        let screen = ThreadMapper.screen(log.inputs(), now: log.now)

        #expect(screen.lines == ["Failed: The sandbox provider had no machine free for an hour."])
    }
}
