import QuartzCore
import SwiftUI

/// How far everything in a thread is open: the one place that knows.
///
/// A thread is told at three lengths. At 0 each run is one sentence, at 1
/// every stretch of work is, and at 2 every one of those is open to its
/// steps. A pinch moves the whole thread between them, and a tap opens or
/// folds one thing against the length. Both only say how far; the rows'
/// heights and what shows of them follow, so either can be stopped at any
/// point and turned round.
@MainActor
@Observable
final class Folding {
    nonisolated enum Thing: Sendable, Hashable {
        /// A run: its sentence, or its story.
        case run(String)
        /// A stretch of work: its sentence alone, or with its steps.
        case stretch(String)
        /// Anything else that opens in place, which no pinch touches.
        case part(String)

        /// How far it is open at a length.
        func share(at length: CGFloat) -> CGFloat {
            switch self {
            case .run: min(1, max(0, length))
            case .stretch: min(1, max(0, length - 1))
            case .part: 0
            }
        }
    }

    /// The length the thread rests at, or is on its way to.
    private(set) var length = 1
    /// Two fingers are down, or the whole thread is on its way: all that may
    /// open is got ready, so that no row is made while it moves.
    private(set) var isReady = false
    /// What the reader opened or folded against the length.
    private var opened: [Thing: Bool] = [:]
    /// What stands open once the thread is at the length it goes to, though
    /// that does not have it.
    private var kept: Set<Thing> = []
    /// What of it is on its way, and how far it is.
    private var moving: [Thing: CGFloat] = [:]
    /// The length as it is drawn.
    private var drawn: CGFloat = 1

    /// The page keeps a row where it is while what is above it changes.
    @ObservationIgnored var page: FoldingPage?
    /// The length the thread last rested at: `opened` is against this one.
    @ObservationIgnored private var base = 1
    @ObservationIgnored private var springs: [Thing: Damped] = [:]
    @ObservationIgnored private var spring: Damped?
    @ObservationIgnored private var pinch: Pinch?
    /// What opens is made and measured: before that, the page could not
    /// keep its place under it.
    @ObservationIgnored private var isMade = false
    @ObservationIgnored private var waits = 0
    @ObservationIgnored private var frames: Frames?

    // MARK: How far

    func isOpen(_ thing: Thing) -> Bool {
        let rests = thing.share(at: CGFloat(length)) == 1
        return length == base ? opened[thing] ?? rests : rests || kept.contains(thing)
    }

    func share(_ thing: Thing) -> CGFloat {
        if let share = moving[thing] { return share }
        let open = opened[thing], isKept = kept.contains(thing)
        if open == nil, !isKept { return thing.share(at: drawn) }
        // By hand it stands where the length does not have it, and goes
        // from there to where the next length does.
        let by = drawn - CGFloat(base), way = min(1, abs(by))
        if case .part = thing { return open == true ? 1 : 0 }
        let from = open.map { $0 ? 1 : 0 } ?? thing.share(at: CGFloat(base))
        let to = isKept ? 1 : thing.share(at: way < 1 ? CGFloat(base) + (by < 0 ? -1 : 1) : drawn)
        return from * (1 - way) + to * way
    }

    /// The length as it is drawn, 0 to 2.
    var position: CGFloat { min(2, max(0, drawn)) }

    // MARK: A tap

    /// Opens or folds one thing. `row` stays where it is on the page.
    func toggle(_ thing: Thing, at row: String, still: Bool = false) {
        page?.keep(row)
        turn(thing, still: still)
        run()
    }

    private func turn(_ thing: Thing, still: Bool) {
        let share = share(thing), open = !isOpen(thing)
        moving[thing] = share
        opened[thing] = open
        let goal: CGFloat = open ? 1 : 0
        var spring = springs[thing] ?? Damped(share, pace: thing.pace)
        if still { spring = Damped(goal, goal: goal, pace: thing.pace) }
        spring.goal = goal
        springs[thing] = spring
    }

    // MARK: A length

    /// Takes the thread to a length, with what was opened by hand put back
    /// and only `kept` open against it.
    func go(to length: Int, keeping kept: Set<Thing> = [], still: Bool = false) {
        let goal = CGFloat(length)
        self.length = length
        self.kept = length == base ? [] : kept
        if drawn != goal || spring != nil {
            var spring = spring ?? Damped(drawn, pace: 9)
            if still { spring = Damped(goal, goal: goal, pace: 9) }
            spring.goal = goal
            self.spring = spring
        }
        if length == base {
            for thing in kept.union(opened.keys) where !thing.isPart {
                if isOpen(thing) != (kept.contains(thing) || thing.share(at: goal) == 1) { turn(thing, still: still) }
            }
        }
        run()
    }

    // MARK: A pinch

    /// Two fingers are on the page.
    func getReady() {
        if !isReady { (isMade, waits) = (false, 0) }
        isReady = true
    }

    func pinchBegan(at y: CGFloat) {
        spring = nil
        pinch = Pinch(from: drawn, y: y)
        page?.keep(near: y)
        run()
    }

    /// `y` is where the fingers are, while there are two of them. The page
    /// goes there with the next frame: moved in between, it would be drawn
    /// before its rows are laid out.
    func pinched(to scale: CGFloat, y: CGFloat?) {
        pinch?.scale = max(scale, 0.01)
        if let y { pinch?.y = y }
    }

    /// `speed`: lengths a second.
    func pinchEnded(speed: CGFloat, still: Bool = false) {
        guard let pinch else { return }
        self.pinch = nil
        length = pinch.nearest(to: pinch.length + 0.1 * speed)
        let goal = CGFloat(length)
        spring = still ? Damped(goal, goal: goal, pace: 9) : Damped(drawn, speed: speed, goal: goal, pace: 9)
    }

    /// The fingers left without a pinch.
    func pinchFailed() {
        if frames == nil { isReady = false }
    }

    // MARK: On its way

    /// Every change of how far things are open. On a sheet no page follows.
    private func change(_ change: () -> Void) {
        if let page { page.follow(change) } else { change() }
    }

    /// That takes a frame or two. A row that is never measured must not
    /// keep the page from moving.
    private func check() -> Bool {
        waits += 1
        if !isMade { isMade = page?.isMade ?? true || waits > 8 }
        return isMade
    }

    private func run() {
        getReady()
        if frames == nil { frames = Frames { [weak self] in self?.tick($0) } }
    }

    /// One frame of the display.
    func tick(_ seconds: CGFloat) {
        guard check() else {
            // The page goes with the fingers from where they are by then.
            pinch?.begin()
            return
        }
        // The page is let go once the last of it is laid out.
        let isDone = page?.step(seconds) ?? true && spring == nil && springs.isEmpty && pinch == nil
        if let pinch { page?.move(to: pinch.y) }
        change {
            if let pinch { drawn = pinch.length }
            if var spring {
                spring.step(seconds)
                self.spring = spring.isAtRest ? nil : spring
                drawn = spring.value
                if spring.isAtRest { rest() }
            }
            for (thing, var spring) in springs {
                spring.step(seconds)
                springs[thing] = spring.isAtRest ? nil : spring
                moving[thing] = spring.isAtRest ? nil : spring.value
            }
        }
        if isDone { stop() }
    }

    /// The thread has come to a length: everything in it is as that has it.
    private func rest() {
        drawn = CGFloat(length)
        guard length != base else { return }
        base = length
        opened = opened.filter(\.key.isPart)
        for thing in kept { opened[thing] = true }
        kept = []
    }

    private func stop() {
        frames?.stop()
        frames = nil
        isReady = false
        page?.letGo()
    }
}

/// Two fingers on the page, and the length they take it to.
private nonisolated struct Pinch {
    let from: CGFloat
    var y: CGFloat
    var scale: CGFloat = 1
    private var start: CGFloat = 1

    init(from: CGFloat, y: CGFloat) {
        self.from = from
        self.y = y
    }

    mutating func begin() { start = scale }

    /// One pinch goes one length further; past that the page gives a little.
    var length: CGFloat {
        let wanted = from + 1.1 * log2(scale / start)
        let end = min(max(wanted, CGFloat(nearest(to: from - 1))), CGFloat(nearest(to: from + 1)))
        return end + (wanted - end) / 4
    }

    /// The length to rest at, not more than one from where it began.
    func nearest(to length: CGFloat) -> Int {
        let near = Int(from.rounded())
        return min(max(Int(length.rounded()), near - 1, 0), near + 1, 2)
    }
}

private nonisolated extension Folding.Thing {
    /// A run has further to go than a sentence.
    var pace: CGFloat {
        if case .run = self { 9 } else { 11 }
    }

    var isPart: Bool {
        if case .part = self { true } else { false }
    }
}

/// What a page does for a ``Folding``.
@MainActor
protocol FoldingPage: AnyObject {
    /// All that is on it is measured, open or not.
    var isMade: Bool { get }
    func keep(_ row: String)
    func keep(near y: CGFloat)
    func move(to y: CGFloat)
    /// Takes the row it keeps to where that is to be; true once it is there.
    func step(_ seconds: CGFloat) -> Bool
    /// Makes a change and has the page follow it.
    func follow(_ change: () -> Void)
    func letGo()
}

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

/// The display's frames, at its full rate, for as long as this is held.
@MainActor
final class Frames {
    private var link: CADisplayLink?
    private var last: CFTimeInterval = 0
    private let step: (_ seconds: CGFloat) -> Void

    init(_ step: @escaping (_ seconds: CGFloat) -> Void) {
        self.step = step
        let link = CADisplayLink(target: self, selector: #selector(tick(_:)))
        link.preferredFrameRateRange = .full
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    func stop() {
        link?.invalidate()
        link = nil
    }

    @objc private func tick(_ link: CADisplayLink) {
        let seconds = last == 0 ? link.duration : min(link.targetTimestamp - last, 1 / 30)
        last = link.targetTimestamp
        step(seconds)
    }
}
