import SwiftUI

/// The page on its way, on a spring without overshoot.
///
/// SwiftUI's animated scroll puts the page at its goal at once and only
/// draws the way there. A lazy stack goes by where the page is, so it drops
/// the rows that will be out of sight while they still show, and the top of
/// the screen is blank for as long as the scroll takes. Here the page is
/// where it is drawn. More that lands on the way moves the goal and not the
/// speed.
@MainActor
final class Glide {
    private var page: ScrollPage?
    private var room: CGFloat = 0
    private var move: (_ top: CGFloat, _ goal: CGFloat) -> Void = { _, _ in }
    private var arrived: () -> Void = {}

    private var link: CADisplayLink?
    private var lastFrame: CFTimeInterval = 0
    /// Where the page goes, and where it was last asked to be: finer than
    /// where it is, which is on a whole pixel.
    private var goal: CGFloat = 0 {
        didSet { if abs(goal - oldValue) > 0.5 { latest = lastFrame + Self.longest } }
    }
    private var asked: CGFloat = 0
    /// Points a second.
    private var speed: CGFloat = 0
    /// When it is over, there or not: a page can go no further than its
    /// content.
    private var latest: CFTimeInterval = 0
    private static let longest: CFTimeInterval = 3 * Motion.glideResponse

    func start(
        page: ScrollPage, from start: CGFloat, room: CGFloat, atOnce: Bool,
        move: @escaping (_ top: CGFloat, _ goal: CGFloat) -> Void, arrived: @escaping () -> Void
    ) {
        stop()
        self.page = page
        self.room = room
        self.move = move
        self.arrived = arrived
        lastFrame = CACurrentMediaTime()
        latest = lastFrame + Self.longest
        goal = (page.place.top + page.place.past).rounded(.up) + room
        asked = atOnce ? goal : start
        speed = 0
        let link = CADisplayLink(target: self, selector: #selector(tick(_:)))
        link.preferredFrameRateRange = .full
        link.add(to: .main, forMode: .common)
        self.link = link
        move(asked, goal)
    }

    func stop() {
        link?.invalidate()
        link = nil
        page = nil
        move = { _, _ in }
        arrived = {}
    }

    @objc private func tick(_ link: CADisplayLink) {
        guard let page else { return stop() }
        page.look()
        let seconds = min(max(link.targetTimestamp - lastFrame, 0), 1 / 30)
        lastFrame = link.targetTimestamp

        // Rows above were laid out and took the page with them.
        let drift = page.place.top - asked
        if abs(drift) > 1 {
            asked += drift
            goal += drift
        }
        let end = page.place.top + page.place.past
        if end > goal + 0.5 || room == 0 { goal = end + room }

        let left = goal - asked
        guard lastFrame < latest, abs(left) > 0.5 || abs(speed) > 20 else {
            let arrived = arrived
            stop()
            return arrived()
        }
        var pace = 2 * CGFloat.pi / Motion.glideResponse
        // The end can turn out to be nearer than guessed: slow down in
        // time, and not past it.
        if left > 0 { pace = max(pace, speed / left) }
        let pull = speed - pace * left
        let decay = exp(-pace * seconds)
        let leftAfter = (left - pull * seconds) * decay
        speed = (speed - pace * pull * seconds) * decay
        asked += left - leftAfter
        move(asked, goal)
    }
}
