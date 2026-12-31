import Foundation
import Testing

/// What the machine's page says, and the one thing it offers to do.
struct MachineStoryTests {
    private let working = MachinePowerState(phase: .working, turnOpen: true)

    private func story(
        _ shown: LiveViewPhase, power: MachinePowerState? = nil, canRetry: Bool = true, doing: MachineWork.Doing? = nil,
        _ change: (inout MachineViewState) -> Void = { _ in }
    ) -> MachineStory {
        var view = MachineViewState.idle
        view.phase = shown
        change(&view)
        return MachineStory(power: power ?? working, view: view, shown: shown, canRetry: canRetry, doing: doing)
    }

    @Test func theAgentDrivesOnlyWhatIsOnTheScreen() {
        let driving = story(.sample, doing: .driving("Opening localhost:3000"))
        #expect(driving.title == "The agent is driving" && driving.detail == "Opening localhost:3000")
        let testing = story(.sample, doing: .step("Running the tests"))
        #expect(testing.title == "The agent is working" && testing.detail == "Running the tests")
        #expect(driving.next == .takeControl && testing.next == .takeControl)
    }

    @Test func atRestItSaysWhenItPauses() {
        let pauses = Date(timeIntervalSince1970: 60)
        #expect(story(.sample, power: MachinePowerState(phase: .running, pausesAt: pauses)).pausesAt == pauses)
        #expect(
            story(.sample, power: MachinePowerState(phase: .running, turnOpen: true, pausesAt: pauses)).pausesAt == nil)
    }

    @Test func whatTheAgentDoesIsKnownBeforeItsScreen() {
        let opening = story(.loading, doing: .step("Running the tests"))
        #expect(opening.title == "The agent is working" && opening.detail == "Opening the screen")
        #expect(opening.next == .wait)
    }

    @Test func offItOffersToStart() {
        #expect(story(.asleep).next == .start)
    }

    @Test func controlHeldHereCanAlwaysBeHandedBack() {
        for shown in [LiveViewPhase.sample, .loading, .unavailable, .error("The screen stopped answering")] {
            let mine = story(shown) {
                $0.control = .user
                $0.takenHere = true
            }
            #expect(mine.next == .handBack, "\(shown)")
        }
    }

    @Test func controlHeldElsewhereIsTakenOverHere() {
        let other = story(.sample) {
            $0.control = .user
            $0.takenHere = false
        }
        #expect(other.title == "Driven from elsewhere" && other.next == .continueHere)
    }

    /// Between the tap on "Hand back" and the backend's answer, nobody on
    /// another device has it.
    @Test func handingBackReadsAsHandedBack() {
        for shown in [LiveViewPhase.sample, .loading] {
            let handing = story(shown) {
                $0.control = .user
                $0.controlPending = true
            }
            #expect(handing == story(shown) { $0.controlPending = true }, "\(shown)")
        }
    }

    @Test func retryIsOfferedOnlyWhereItHelps() {
        #expect(story(.unavailable).next == .retry)
        #expect(story(.unavailable, canRetry: false).next == .wait)
    }

    @Test func withoutAConnectionThereIsNothingToAsk() {
        let offline = story(.sample) { $0.offline = true }
        #expect(offline.next == .wait && offline.title == "No connection")
    }
}
