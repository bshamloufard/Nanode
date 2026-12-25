import QuartzCore
import Testing
import UIKit

/// The line moves only while something is going on that it can be seen to
/// tell, and what is over stands still.
@MainActor
@Suite struct StatusMarkViewTests {
    /// It has no scene, as the test process has none. One for all of them:
    /// Core Animation still lays out a window that went with its test.
    private static let window = {
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 100, height: 100))
        window.isHidden = false
        return window
    }()

    private func mark(_ state: StatusMarkState) -> StatusMarkView {
        let view = StatusMarkView(size: .row)
        view.show(state, owner: "a")
        Self.window.addSubview(view)
        return view
    }

    private func films(_ view: StatusMarkView) -> [String: CAAnimation] {
        let line = view.layer.sublayers![0]
        return Dictionary(uniqueKeysWithValues: (line.animationKeys() ?? []).map { ($0, line.animation(forKey: $0)!) })
    }

    @Test(arguments: [StatusMarkState.rest, .sleep]) func atRestNothingRuns(_ state: StatusMarkState) {
        #expect(films(mark(state)).isEmpty)
    }

    @Test func workGoesOnUntilItIsOver() throws {
        try #require(!UIAccessibility.isReduceMotionEnabled)
        let film = try #require(films(mark(.work))["act"])
        #expect(film.repeatCount == .infinity)
    }

    @Test func anEndSeenIsPlayedOnceAndLeavesItsLastDrawing() throws {
        try #require(!UIAccessibility.isReduceMotionEnabled)
        let view = mark(.work)
        view.show(.done, owner: "a")
        // The way home, and the ring closing.
        #expect(Set(films(view).keys) == ["home", "act"])
        #expect(films(view).values.allSatisfy { $0.repeatCount == 0 && $0.isRemovedOnCompletion })
        let act = StatusMarkState.done.act
        #expect((view.layer.sublayers![0] as! CAShapeLayer).path == LineSize.row.line(act.drawing(act.length)))
    }

    @Test func anEndNobodySawIsNotToldAgain() {
        #expect(films(mark(.done)).isEmpty)
        let hidden = mark(.work)
        hidden.isPaused = true
        hidden.show(.fail, owner: "a")
        hidden.isPaused = false
        #expect(films(hidden).isEmpty)
    }

    @Test func theLineNeverBendsFromOneThreadsIntoAnothers() throws {
        try #require(!UIAccessibility.isReduceMotionEnabled)
        let view = mark(.work)
        view.show(.read, owner: "b")
        #expect(Set(films(view).keys) == ["act"])
        view.show(.write, owner: "b")
        #expect(films(view)["home"] != nil)
    }

    /// Films made ahead are of the act they are named for.
    @Test func aFilmMadeAheadIsOfItsAct() async throws {
        LineFilm.prepare()
        await LineFilm.preparing?.value
        for state in [StatusMarkState.think, .read, .write, .work, .test, .done] {
            let film = LineFilm.act(state, helpers: 0, size: .panel), act = state.act
            #expect(film.lines.first == LineSize.panel.line(act.drawing(0, helpers: 0)), "\(state)")
            #expect(film.lines.count == film.times.count - 1 && film.duration == act.length / 12, "\(state)")
        }
    }

    @Test func outOfSightItStops() throws {
        try #require(!UIAccessibility.isReduceMotionEnabled)
        let view = mark(.think)
        view.isPaused = true
        #expect(films(view).isEmpty)
        view.isPaused = false
        #expect(!films(view).isEmpty)
        view.removeFromSuperview()
        #expect(films(view).isEmpty)
    }
}
