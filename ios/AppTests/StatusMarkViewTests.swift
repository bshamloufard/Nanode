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

    /// Made ahead or as it is shown, a film is the same.
    @Test func aFilmMadeAheadIsTheSame() async throws {
        LineFilm.prepare()
        await LineFilm.preparing?.value
        var bytes = 0
        for state in StatusMarkState.allCases where !state.isStill {
            for (size, helpers) in [(LineSize.row, 0), (.panel, 0), (.panel, 1), (.panel, 5)] {
                let film = LineFilm.act(state, helpers: helpers, size: size), old = OldFilm(state, helpers: helpers, size: size)
                #expect(film.lines == old.lines && film.dots == old.dots, "\(state)")
                #expect(film.times == old.times && film.duration == old.duration, "\(state)")
                bytes += film.lines.count
            }
        }
        print("MEASURED drawings in all films:", bytes)
    }

    @Test func aStillDrawingIsTheSame() {
        for state in StatusMarkState.allCases {
            for (size, helpers) in [(LineSize.row, 0), (.panel, 0), (.panel, 1), (.panel, 5), (.row, 2)] {
                let still = LineFilm.still(state, helpers: helpers, size: size), act = state.act
                let old = act.drawing(act.isEnd ? act.length : act.still, helpers: helpers)
                #expect(still.line == size.line(old) && still.dots == size.dots(old), "\(state)")
            }
        }
    }

    /// Prints what a film costs. Run it optimised.
    @Test func howLongAFilmTakes() {
        for state in [StatusMarkState.think, .read, .write, .look, .work, .help, .done] {
            let start = ContinuousClock.now
            let film = OldFilm(state, helpers: 2, size: .panel)
            let made = ContinuousClock.now - start
            let again = ContinuousClock.now
            for _ in 0..<100 {
                let act = state.act, still = act.drawing(act.isEnd ? act.length : act.still, helpers: 2)
                _ = (LineSize.panel.line(still), LineSize.panel.dots(still))
            }
            print("MEASURED film \(state): \(made), \(film.lines.count) drawings; still \((ContinuousClock.now - again) / 100)")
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

/// How a film was made before.
private struct OldFilm {
    var lines: [CGPath] = [], dots: [CGPath] = []
    var times: [NSNumber] = []
    let duration: CFTimeInterval

    init(_ state: StatusMarkState, helpers: Int, size: LineSize) {
        let act = state.act
        let moments = (0..<Int(act.length)).flatMap { act.isBending(Double($0)) ? [Double($0), Double($0) + 0.5] : [Double($0)] }
        duration = act.length / 12
        var last: LineDrawing?
        for n in moments {
            let next = act.drawing(n, helpers: helpers)
            guard next != last else { continue }
            lines.append(size.line(next))
            dots.append(size.dots(next, after: last))
            times.append(NSNumber(value: n / act.length))
            last = next
        }
        times.append(1)
    }
}
