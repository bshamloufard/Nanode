import QuartzCore

/// A spring that goes to its goal without passing it, a frame at a time.
nonisolated struct Damped: Sendable, Equatable {
    private(set) var value: CGFloat
    private var speed: CGFloat
    var goal: CGFloat
    private let pace: CGFloat

    init(_ value: CGFloat, speed: CGFloat = 0, goal: CGFloat = 0, pace: CGFloat) {
        self.value = value
        self.speed = speed
        self.goal = goal
        self.pace = pace
    }

    var isAtRest: Bool { value == goal && speed == 0 }

    /// There at once, and staying.
    mutating func jump(to value: CGFloat) {
        (self.value, goal, speed) = (value, value, 0)
    }

    /// On its way from where it is, with the speed it has or is given.
    mutating func go(to goal: CGFloat, speed: CGFloat? = nil, still: Bool = false) {
        if still { return jump(to: goal) }
        self.goal = goal
        if let speed { self.speed = speed }
    }

    mutating func step(_ seconds: CGFloat) {
        let left = value - goal, pull = speed + pace * left
        let decay = exp(-pace * seconds)
        value = goal + (left + pull * seconds) * decay
        speed = (speed - pace * pull * seconds) * decay
        if abs(value - goal) < 0.001, abs(speed) < 0.02 { (value, speed) = (goal, 0) }
    }
}

/// The display's frames, at its full rate, for as long as this is held or
/// until it is stopped.
@MainActor
final class Frames {
    private var link: CADisplayLink?
    /// When the frame being made is shown; 0 before the first, or with
    /// `fromNow` when they began.
    private(set) var last: CFTimeInterval = 0
    private let step: (_ seconds: CGFloat) -> Void

    /// - Parameter fromNow: the first step says how long it has been since
    ///   now, for what already moves (a finger let go). Without it that step
    ///   is one frame, however long the first one took to build.
    init(fromNow: Bool = false, _ step: @escaping (_ seconds: CGFloat) -> Void) {
        self.step = step
        if fromNow { last = CACurrentMediaTime() }
        let link = CADisplayLink(target: Target(self), selector: #selector(Target.tick(_:)))
        link.preferredFrameRateRange = .full
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    func stop() {
        link?.invalidate()
        link = nil
    }

    private func tick(_ link: CADisplayLink) {
        let seconds = last == 0 ? link.duration : min(max(0, link.targetTimestamp - last), 1 / 30)
        last = link.targetTimestamp
        step(seconds)
    }

    /// What the link holds in place of the frames themselves: a view that
    /// goes in the middle of a move would leave them running for good.
    @MainActor
    private final class Target {
        private weak var frames: Frames?

        init(_ frames: Frames) { self.frames = frames }

        @objc func tick(_ link: CADisplayLink) {
            guard let frames else { return link.invalidate() }
            frames.tick(link)
        }
    }
}
