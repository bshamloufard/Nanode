import Metal
import QuartzCore
import Testing
import UIKit

/// A status mark has one picture up at a time: its still frame while
/// nothing moves, its live layer while something does. The still frame a
/// moving mark began from stays only until the live layer has drawn; left
/// up, it shows through every frame after, as a second mark behind the
/// first.
@MainActor
@Suite struct StatusMarkViewTests {
    private func mark(_ state: StatusMarkState, in window: UIWindow? = nil) -> StatusMarkView {
        let view = StatusMarkView()
        view.frame = CGRect(x: 40, y: 40, width: 20, height: 20)
        view.show(state, helpers: 0, owner: .nobody, size: 20, frame: .live)
        window?.addSubview(view)
        return view
    }

    /// A window with no scene: the test process has none.
    private func window() -> UIWindow {
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 100, height: 100))
        window.isHidden = false
        return window
    }

    /// Hands the mark's live layer `count` frames, as the clock would.
    private func draw(_ view: StatusMarkView, frames count: Int) throws {
        let renderer = try #require(StatusMarkRenderer.shared)
        let now = CACurrentMediaTime()
        for i in 0..<count {
            let commands = try #require(renderer.makeCommandBuffer())
            view.encodeFrame(at: now + Double(i) / 60, into: commands)
            commands.commit()
        }
    }

    @Test func aMarkAtRestShowsItsStillFrameAlone() {
        let view = mark(.rest, in: window())
        #expect(view.showsStill)
        #expect(!view.isLive)
    }

    @Test func aMarkThatStartsMovingTakesItsStillFrameDown() throws {
        guard !UIAccessibility.isReduceMotionEnabled else { return }
        let view = mark(.rest, in: window())
        view.show(.work, helpers: 0, owner: .nobody, size: 20, frame: .live)
        // Until the live layer has drawn, the still frame covers for it.
        #expect(view.isLive)
        #expect(view.showsStill)
        try draw(view, frames: 1)
        #expect(view.showsStill)
        try draw(view, frames: 1)
        #expect(view.isLive)
        #expect(!view.showsStill)
    }

    @Test func aMarkThatAppearsMovingNeverShowsAStillFrame() throws {
        guard !UIAccessibility.isReduceMotionEnabled else { return }
        let view = mark(.work)
        #expect(!view.showsStill)
        #expect(!view.isLive)
        window().addSubview(view)
        #expect(view.isLive)
        #expect(!view.showsStill)
    }

    @Test func aMarkThatLeavesItsWindowMovingShowsNothing() throws {
        guard !UIAccessibility.isReduceMotionEnabled else { return }
        let view = mark(.think, in: window())
        try draw(view, frames: 2)
        view.removeFromSuperview()
        #expect(!view.showsStill)
        #expect(!view.isLive)
    }

    @Test func aMarkThatStopsShowsItsStillFrameAlone() throws {
        guard !UIAccessibility.isReduceMotionEnabled else { return }
        let view = mark(.work, in: window())
        try draw(view, frames: 2)
        view.show(.done, helpers: 0, owner: .nobody, size: 20, frame: .live)
        // The morph into the check is live; the clock settles it when it ends.
        #expect(view.isLive)
        #expect(!view.showsStill)
        view.settle()
        #expect(view.showsStill)
        #expect(!view.isLive)
    }
}
