import CoreGraphics
import Foundation
import Testing

// How far a thread is open: through a pinch, a tap, and one while the other
// is on its way.

@MainActor
@Suite("How far a thread is open")
struct FoldingTests {
    private let run = Folding.Thing.run("r"), stretch = Folding.Thing.stretch("w"), part = Folding.Thing.part("p")

    private func pinch(_ folding: Folding, to scale: CGFloat) {
        folding.pinched(to: scale, y: nil)
        folding.tick(1 / 60)
    }

    private func letGo(_ folding: Folding) {
        folding.pinchEnded(speed: 0, still: true)
        folding.tick(1 / 60)
    }

    @Test func aThreadRestsAsItsStory() {
        let folding = Folding()
        #expect(folding.share(run) == 1)
        #expect(folding.share(stretch) == 0)
        #expect(folding.share(part) == 0)
    }

    @Test func aPinchFollowsTheFingersBothWays() {
        let folding = Folding()
        folding.pinchBegan(at: 0)
        pinch(folding, to: 0.7)
        let near = folding.share(run)
        #expect(near < 0.6 && near > 0.3)
        // Turned round, and past where it began.
        pinch(folding, to: 1)
        #expect(folding.share(run) == 1)
        pinch(folding, to: 1.4)
        #expect(folding.share(stretch) > 0.4)
    }

    @Test func onePinchGoesOneLengthFurther() {
        let folding = Folding()
        folding.pinchBegan(at: 0)
        pinch(folding, to: 8)
        letGo(folding)
        #expect(folding.length == 2)
        folding.pinchBegan(at: 0)
        pinch(folding, to: 0.05)
        letGo(folding)
        #expect(folding.length == 1)
    }

    @Test func aPinchThatHardlyMovedGoesBack() {
        let folding = Folding()
        folding.pinchBegan(at: 0)
        pinch(folding, to: 0.9)
        letGo(folding)
        #expect(folding.length == 1)
        #expect(folding.share(run) == 1)
    }

    @Test func aTapOpensOneThingAndThePinchTakesItAlong() {
        let folding = Folding()
        folding.toggle(stretch, at: "row", still: true)
        folding.toggle(part, at: "row", still: true)
        folding.tick(1 / 60)
        #expect(folding.share(stretch) == 1)
        #expect(folding.share(.stretch("other")) == 0)
        // Open already, it stays so while the others open.
        folding.pinchBegan(at: 0)
        pinch(folding, to: 1.3)
        #expect(folding.share(stretch) == 1)
        pinch(folding, to: 4)
        letGo(folding)
        // It is as the length has it from now on, and closes with the rest.
        folding.pinchBegan(at: 0)
        pinch(folding, to: 0.3)
        letGo(folding)
        #expect(folding.share(stretch) == 0)
        // What no length knows of stays as the reader left it.
        #expect(folding.isOpen(part))
    }

    @Test func aLengthCanKeepSomethingOpenThatItDoesNotHave() {
        let folding = Folding(), other = Folding.Thing.stretch("other")
        folding.toggle(other, at: "row", still: true)
        folding.go(to: 1, keeping: [stretch], still: true)
        folding.tick(1 / 60)
        #expect(folding.isOpen(stretch) && folding.share(stretch) == 1)
        #expect(folding.share(other) == 0)
        // From the summary the run opens, and what is kept with it.
        folding.go(to: 0, still: true)
        folding.tick(1 / 60)
        #expect(folding.share(run) == 0 && folding.share(stretch) == 0)
        folding.go(to: 1, keeping: [stretch], still: true)
        folding.tick(1 / 60)
        #expect(folding.share(run) == 1 && folding.share(stretch) == 1)
        folding.go(to: 1, still: true)
        folding.tick(1 / 60)
        #expect(folding.share(stretch) == 0)
    }

    @Test func aLengthTurnsRoundOnItsWay() {
        let folding = Folding()
        folding.go(to: 2)
        for _ in 0..<12 { folding.tick(1 / 60) }
        let way = folding.position
        #expect(way > 1 && way < 2)
        folding.go(to: 1)
        folding.tick(1 / 60)
        #expect(abs(folding.position - way) < 0.1)
        for _ in 0..<120 { folding.tick(1 / 60) }
        #expect(folding.position == 1 && folding.share(stretch) == 0)
    }

    @Test func aSpringArrivesWithoutPassingItsGoal() {
        var spring = Damped(0, goal: 1, pace: 9)
        var last: CGFloat = 0
        for _ in 0..<240 where !spring.isAtRest {
            spring.step(1 / 120)
            #expect(spring.value >= last && spring.value <= 1)
            last = spring.value
        }
        #expect(spring.isAtRest)
    }
}

@Suite("When a question can be answered")
struct QuestionViewTests {
    @Test func onlyOnceAllOfItHasBeenOnTheScreen() {
        var view = QuestionView()
        view.stands(at: 300, to: 900, height: 600)
        #expect(view.isOnPage && !view.isRead)
        view.stands(at: -100, to: 500, height: 600)
        #expect(view.isRead)
    }

    @Test func oneTallerThanTheScreenIsReadFromItsTopToItsEnd() {
        var view = QuestionView()
        view.stands(at: -400, to: 600, height: 600)
        #expect(!view.isRead)
        view.stands(at: 0, to: 1_000, height: 600)
        #expect(view.isRead)
    }

    @Test func oneThatIsScrolledAwayIsNotOnThePage() {
        var view = QuestionView()
        view.stands(at: 100, to: 400, height: 600)
        view.stands(at: 700, to: 1_000, height: 600)
        #expect(view.isRead && !view.isOnPage)
    }
}
