import Foundation
import NanodeClient
import NanodeProto
import Testing

/// What the thread header and the machine sheet say about the machine.
@Suite("Machine power words")
struct MachinePowerStateTests {
    let now = Date(timeIntervalSince1970: 1_800_000_000)

    func running(pausesIn seconds: TimeInterval?) -> MachinePowerState {
        MachinePowerState(phase: .running, pausesAt: seconds.map { now.addingTimeInterval($0) })
    }

    @Test func countsDownInWholeMinutesThenSeconds() {
        #expect(running(pausesIn: 240).headline(now: now) == "Running · pauses in 4 min")
        #expect(running(pausesIn: 240.5).headline(now: now) == "Running · pauses in 5 min")
        #expect(running(pausesIn: 61).headline(now: now) == "Running · pauses in 2 min")
        #expect(running(pausesIn: 60).headline(now: now) == "Running · pauses in 1 min")
        #expect(running(pausesIn: 59.2).headline(now: now) == "Running · pauses in 1 min")
        #expect(running(pausesIn: 40).headline(now: now) == "Running · pauses in 40 s")
        #expect(running(pausesIn: 0.3).headline(now: now) == "Running · pauses in 1 s")
    }

    @Test func atTheDeadlineItIsPausingSoon() {
        #expect(running(pausesIn: 0).headline(now: now) == "Running · pausing soon")
        #expect(running(pausesIn: -30).headline(now: now) == "Running · pausing soon")
        #expect(running(pausesIn: 0).pausesValue(now: now) == "Soon")
    }

    @Test func withoutADeadlineItIsJustRunning() {
        #expect(running(pausesIn: nil).headline(now: now) == "Running")
        #expect(!running(pausesIn: nil).counts)
        // A decision waits mid-turn: on, no countdown, pauses after the turn.
        let waiting = MachinePowerState(phase: .running, turnOpen: true, pausesAt: now.addingTimeInterval(60))
        #expect(waiting.headline(now: now) == "Running")
        #expect(waiting.pausesValue(now: now) == "After this turn")
        #expect(!waiting.canPause)
    }

    @Test func everyPhaseHasItsWord() {
        let words: [(MachinePhase, String)] = [
            (.working, "Working"), (.starting, "Starting…"), (.waitingForMachine, "Waiting for a machine"),
            (.pausing, "Pausing…"), (.paused, "Paused"), (.shuttingDown, "Shutting down…"),
            (.shutDown, "Shut down"), (.failed, "Failed"),
        ]
        for (phase, word) in words {
            #expect(MachinePowerState(phase: phase).headline(now: now) == word)
        }
    }

    @Test func sheetRows() {
        let working = MachinePowerState(phase: .working, turnOpen: true, shutsDownAfterSecs: 259_200)
        #expect(working.pausesValue(now: now) == "After this turn")
        #expect(working.shutsDownValue(now: now) == "3 days after it pauses")
        #expect(!working.canPause)

        let idle = MachinePowerState(phase: .running, pausesAt: now.addingTimeInterval(200))
        #expect(idle.pausesValue(now: now) == "In 4 min")
        #expect(idle.shutsDownValue(now: now) == nil)
        #expect(idle.canPause)

        let paused = MachinePowerState(phase: .paused, shutsDownAt: now.addingTimeInterval(2 * 86_400 + 4 * 3_600))
        #expect(paused.pausesValue(now: now) == nil)
        #expect(paused.shutsDownValue(now: now) == "In 2 days 4 hours")
        #expect(!paused.canPause)

        #expect(MachinePowerState(phase: .shutDown).shutsDownValue(now: now) == nil)
    }

    /// A machine coming up says "Starting…", first time or not, and the
    /// header, the machine panel and the thread list read the same phase.
    @Test func aMachineComingUpIsStartingEverywhere() {
        for state in [ThreadState.pendingCreate, .waking] {
            let thread = ThreadLogBuilder.thread(state: state)
            #expect(ThreadMapper.phase(of: thread, working: false, needsDecision: false) == .starting)
            let row = ThreadMapper.row(thread, needsDecision: false, now: now)
            #expect(row?.subtitle == "Starting…")
            #expect(row?.group == .running)
        }
        #expect(ThreadMapper.phase(of: nil, working: false, needsDecision: false) == .starting)
        #expect(
            ThreadMapper.phase(of: ThreadLogBuilder.thread(state: .cold), working: false, needsDecision: false)
                == .shutDown)
    }
}
