import Foundation
import Testing

/// What the machine's page says, and the one thing it offers to do.
struct MachineStoryTests {
    private let working = MachinePowerState(phase: .working, turnOpen: true)

    private func story(
        _ shown: LiveViewPhase, power: MachinePowerState? = nil, canRetry: Bool = true, detail: String? = nil,
        _ change: (inout MachineViewState) -> Void = { _ in }
    ) -> MachineStory {
        var view = MachineViewState.idle
        view.phase = shown
        change(&view)
        return MachineStory(power: power ?? working, view: view, shown: shown, canRetry: canRetry, detail: detail)
    }

    @Test func theAgentDrivesOnlyWhileItWorks() {
        let busy = story(.sample, detail: "pnpm test")
        #expect(busy.mark == .work && busy.next == .takeControl)
        #expect(busy.detail == "pnpm test" && busy.detailIsCode)

        let pauses = Date(timeIntervalSince1970: 60)
        let idle = story(.sample, power: MachinePowerState(phase: .running, pausesAt: pauses), detail: "pnpm test")
        #expect(idle.mark == .rest && idle.pausesAt == pauses)
        #expect(idle.detail != "pnpm test")
    }

    @Test func offItOffersToStart() {
        #expect(story(.asleep).next == .start)
    }

    @Test func controlHeldHereCanAlwaysBeHandedBack() {
        for shown in [LiveViewPhase.sample, .loading, .unavailable, .error("The screen stopped answering")] {
            let mine = story(shown) { $0.control = .user; $0.takenHere = true }
            #expect(mine.next == .handBack, "\(shown)")
        }
    }

    @Test func controlHeldElsewhereIsTakenOverHere() {
        let other = story(.sample) { $0.control = .user; $0.takenHere = false }
        #expect(other.mark == .ask && other.next == .continueHere)
    }

    @Test func retryIsOfferedOnlyWhereItHelps() {
        #expect(story(.unavailable).next == .retry)
        #expect(story(.unavailable, canRetry: false).next == .wait)
    }

    @Test func withoutAConnectionThereIsNothingToAsk() {
        let offline = story(.sample) { $0.offline = true }
        #expect(offline.next == .wait && offline.mark == .offline)
    }
}
