import CoreGraphics
import Foundation

/// What an agent is doing, or how it ended, as the line shows it.
nonisolated enum StatusMarkState: String, CaseIterable, Sendable, Hashable {
    /// Nothing is going on. The machine is on.
    case rest
    /// The machine is asleep.
    case sleep
    /// The machine is starting, or a message is on its way.
    case boot
    case think
    /// Reading, searching, the web.
    case read
    /// Changing files, or writing to the user.
    case write
    /// The browser or the screen.
    case look
    /// The tests, the types, the linter, the build.
    case test
    /// Any other command, and work of which no more is known.
    case work
    /// Helpers are at it.
    case help
    /// Waiting for a background task.
    case wait
    /// The user has to decide.
    case ask
    /// A commit, a push, a pull request.
    case ship
    case done, fail, stop, offline

    /// Something is under way that will end by itself.
    var isWork: Bool {
        switch self {
        case .boot, .think, .read, .write, .look, .test, .work, .help, .wait, .ship: true
        case .rest, .sleep, .ask, .done, .fail, .stop, .offline: false
        }
    }
}

/// What the line and the dots do for a status, as a film of `length`
/// drawings. Each starts and ends at rest, so any can follow any.
nonisolated struct LineAct: Sendable {
    /// From drawing `at` on it goes to `to`, which may itself keep moving.
    struct Step<Value: Sendable>: Sendable {
        var at: Double
        var move = LineMove()
        var to: @Sendable (_ n: Double, _ pose: LinePose) -> Value
    }

    let length: Double
    /// The drawing it stands still on, where nothing may move.
    let still: Double
    /// It plays once and stays as it ends.
    var isEnd = false
    let line: [Step<LinePose>]
    let dots: [Step<[LineDot]>]
    var blinks: Set<Int> = []
    var helpers: [Step<[LineDot]>] = []
    var gap: @Sendable (Double) -> Double = { _ in 0 }

    /// Drawing `n`.
    func drawing(_ n: Double, helpers count: Int = 2) -> LineDrawing {
        let n = isEnd ? min(n, length) : n.truncatingRemainder(dividingBy: length)
        let pose = Self.pose(line[...], n)
        var drawing = LineDrawing(pose: pose, gap: gap(n), dots: Self.dots(dots[...], n, pose))
        if blinks.contains(Int(n)) { drawing.dots = drawing.dots.map(\.shut) }
        if !helpers.isEmpty { drawing.helpers = Array(Self.dots(helpers[...], n, pose).prefix(2 * count)) }
        return drawing
    }

    /// Whether the line bends at drawing `n`: then the half drawings are
    /// shown too.
    func isBending(_ n: Double) -> Bool {
        line.contains { $0.at > 0 && $0.move.curve != .cut && n >= $0.at && n < $0.at + 7 }
    }

    /// How many drawings a move is given before it is taken as over.
    private static let longest = 14.0

    private static func pose(_ steps: ArraySlice<Step<LinePose>>, _ n: Double) -> LinePose {
        let i = steps.lastIndex { $0.at <= n } ?? steps.startIndex, step = steps[i], since = n - step.at
        let to = step.to(since, .rest)
        if i == steps.startIndex || step.move.curve == .cut || since > longest { return to }
        return pose(steps[..<i], step.at).bent(to: to, after: since, step.move)
    }

    private static func dots(_ steps: ArraySlice<Step<[LineDot]>>, _ n: Double, _ pose: LinePose) -> [LineDot] {
        let i = steps.lastIndex { $0.at <= n } ?? steps.startIndex, step = steps[i], since = n - step.at
        let to = step.to(since, pose)
        if i == steps.startIndex || step.move.curve == .cut || since > longest { return to }
        let from = dots(steps[..<i], step.at, pose), k = step.move.curve.progress(since)
        return zip(from, to).map { $0.moved(to: $1, k, arc: step.move.arc) }
    }
}

nonisolated extension LineDrawing {
    /// On its way home, `n` of the five drawings after another status came.
    func home(to first: LineDrawing, after n: Double) -> LineDrawing {
        let k = LineMove.Curve.go.progress(n)
        return LineDrawing(
            pose: pose.bent(to: first.pose, after: n, LineMove()), gap: mix(gap, first.gap, k),
            dots: zip(dots, first.dots).map { $0.moved(to: $1, k) })
    }
}

private nonisolated extension LineDot {
    var shut: LineDot { LineDot(x: x, y: y, isShut: true, size: size) }

    func moved(to other: LineDot, _ k: Double, arc: Double = 0) -> LineDot {
        let t = min(1, max(0, k))
        return LineDot(
            x: mix(x, other.x, k), y: mix(y, other.y, k) - arc * 4 * t * (1 - t),
            isShut: k > 0.3 ? other.isShut : isShut, size: mix(size, other.size, k))
    }
}

// MARK: - The poses

nonisolated extension LinePose {
    static let rest = LinePose("M-41 14C-26 17.6 -8 18.4 8 16.4C20 15 30 13 41 14.4")
    fileprivate static let taut = LinePose("M-46 15H46")
    fileprivate static let slack = LinePose("M-46 5C-30 21 -12 26 4 25C20 24 34 17 46 4")
    fileprivate static let breath = LinePose("M-46 5C-30 17 -12 21.6 4 20.6C20 19.8 34 14 46 4")
    fileprivate static let book = LinePose(
        "M0 -2C-9 -8.4 -26 -9 -39 -4.5L-41 22.5C-25 17.5 -9 19 0 26V-2C9 -8.4 26 -9 39 -4.5L41 22.5C25 17.5 9 19 0 26")
    fileprivate static let slump = LinePose(
        "M-49 21C-41 22.6 -35 24 -28 23.6C-21 23 -20 12 -14 12.6C-8 13.4 -11 25.6 -3 26.4C4 27 5 17 11.6 18C18 19 14 27.4 23 27C32 26.6 40 25.4 48 25.8"
    )
    fileprivate static let button = LinePose(
        "M0 -25H15C22 -25 25 -22 25 -15V15C25 22 22 25 15 25H-15C-22 25 -25 22 -25 15V-15C-25 -22 -22 -25 -15 -25H0")
    fileprivate static let screen = LinePose(
        "M-15 35H0V26H-34C-40 26 -42 24 -42 18V-19C-42 -25 -40 -27 -34 -27H34C40 -27 42 -25 42 -19V18C42 24 40 26 34 26H0V35H15"
    )
    /// Handwriting: a row of i's that is written along.
    fileprivate static let script = LinePose(
        "M-50 16.5C-43 17 -40 8 -37 -2C-40 8 -40.5 17.6 -34.5 17.6C-26 17.6 -19 8 -16 -2C-19 8 -19.5 17.6 -13.5 17.6C-5 17.6 2 8 5 -2C2 8 1.5 17.6 7.5 17.6C16 17.6 23 8 26 -2C23 8 22.5 17.6 28.5 17.6C38 17.6 46 15 51 10"
    )
    fileprivate static let tangle = LinePose(
        "M-46 16C-34 16 -18 18 -4 14C12 9 18 -8 6 -14C-8 -20 -24 -6 -18 8C-12 22 16 22 22 6C27 -9 6 -19 -7 -9C-20 1 -12 17 2 17C18 17 30 16 46 16"
    )
    fileprivate static let wave = LinePose("M-46 17C-30 12 -14 22 2 16C18 10 32 20 46 15")
    fileprivate static let cups = LinePose(
        "M-52 -2C-48 18 -26 18 -20 2C-18 -3 -16 -3 -14 2C-9 18 9 18 14 2C16 -3 18 -3 20 2C26 18 48 18 52 -2")
    fileprivate static let parted = LinePose("M-44 14C-30 13 -14 17 0 24C14 17 30 13 44 14")

    /// The book with a page on its way over.
    fileprivate static func leaf(_ x: Double, _ y: Double) -> LinePose {
        LinePose(
            "M0 -2C-9 -8.4 -26 -9 -39 -4.5L-41 22.5C-25 17.5 -9 19 0 26V-2"
                + "C\(x * 0.3) \(-2 + y * 0.55) \(x * 0.72) \(-5 + y * 0.9) \(x) \(-4.5 + y)L\(x * 1.04) \(22 + y)"
                + "C\(x * 0.7) \(18 + y * 0.8) \(x * 0.3) \(20 + y * 0.4) 0 26V-2C9 -8.4 26 -9 39 -4.5L41 22.5C25 17.5 9 19 0 26"
        )
    }

    /// A magnifying glass.
    fileprivate static func glass(_ x: Double, _ y: Double, tilt: Double, radius: Double = 23) -> LinePose {
        let k = radius / 23
        func q(_ a: Double, _ b: Double) -> String {
            "\(x + k * (a * cos(tilt) - b * sin(tilt))) \(y + k * (a * sin(tilt) + b * cos(tilt)))"
        }
        return LinePose(
            "M\(q(-3, -23.4))C\(q(11, -24)) \(q(23, -13)) \(q(23.4, 0))C\(q(23.6, 13)) \(q(13, 23)) \(q(0, 23.2))"
                + "C\(q(-13, 23.4)) \(q(-23.6, 13)) \(q(-23.4, 0))C\(q(-23.2, -13)) \(q(-12, -23.6)) \(q(-1, -23.4))"
                + "C\(q(12, -23.4)) \(q(23.4, -12)) \(q(23.4, 0))C\(q(23.4, 6.6)) \(q(21, 12)) \(q(17, 16.4))L\(q(17 + 19 / k, 16.4 + 19 / k))"
        )
    }

    /// A speech bubble, `up` from its place and pressed to `flat` of its
    /// height. Its tail keeps its shape.
    fileprivate static func bubble(up: Double = 0, flat: Double = 1) -> LinePose {
        func f(_ x: Double, _ y: Double) -> String { "\(x) \(y * flat - up)" }
        func t(_ x: Double, _ y: Double) -> String { "\(x) \(y - up)" }
        return LinePose(
            "M\(f(0, -31))C\(f(22, -31.6)) \(f(39, -21)) \(f(39, -5))C\(f(39, 11)) \(f(22, 20.5)) \(f(1, 20.4))"
                + "C\(f(-4, 20.4)) \(f(-9, 20)) \(f(-13.5, 19))C\(t(-18, 26)) \(t(-24, 31)) \(t(-32, 32.6))"
                + "C\(t(-27, 27)) \(t(-25, 21)) \(f(-25, 14.6))C\(f(-34, 10)) \(f(-39, 3)) \(f(-39, -5))"
                + "C\(f(-39, -20)) \(f(-22, -30.6)) \(f(2, -31))")
    }

    fileprivate static func plane(_ x: Double, _ y: Double) -> LinePose {
        func q(_ a: Double, _ b: Double) -> String { "\(a + x) \(b + y)" }
        return LinePose(
            "M\(q(-58, 14))C\(q(-50, 25)) \(q(-34, 25)) \(q(-29, 15))C\(q(-25.5, 6)) \(q(-36, 3)) \(q(-37.5, 11))"
                + "C\(q(-39, 22)) \(q(-18, 23)) \(q(-3, 10))L\(q(46, -27))L\(q(-24, -9))L\(q(-3, 10))L\(q(5, 29))L\(q(46, -27))"
        )
    }

    /// Bent until its two ends meet, at the top.
    fileprivate static func ring(_ w: Double, _ h: Double) -> LinePose {
        let kw = w * 0.5523, kh = h * 0.5523, top = 1.5 - h, low = 1.5 + h
        return LinePose(
            "M0 \(top)C\(-kw) \(top) \(-w) \(1.5 - kh) \(-w) 1.5C\(-w) \(1.5 + kh) \(-kw) \(low) 0 \(low)"
                + "C\(kw) \(low) \(w) \(1.5 + kh) \(w) 1.5C\(w) \(1.5 - kh) \(kw) \(top) 0 \(top)")
    }

    /// A loop that rolls along the line, the way a thought goes through a
    /// head.
    fileprivate static func loop(_ u: Double) -> LinePose {
        let x = mix(-44, 44, u)
        return LinePose(
            "M-46 16L\(x - 0.01) 16C\(x + 12.1) 16 \(x + 11) -6 \(x) -6C\(x - 11) -6 \(x - 12.1) 16 \(x + 0.01) 16L46 16"
        )
    }

    /// A row of loops that grow out of the line, one after another.
    fileprivate static func knots(_ n: Double) -> LinePose {
        var path = "M-46 17"
        for i in 0..<4 {
            let x = -30 + Double(i) * 20, r = 10 * LineMove.Curve.past.progress(n - Double(i) * 6), top = 17 - 2 * r
            guard r > 0.4 else { continue }
            path +=
                "L\(x) 17C\(x + r) 17 \(x + r * 1.1) \(top) \(x) \(top)C\(x - r * 1.1) \(top) \(x - r) 17 \(x + 0.02) 17"
        }
        return LinePose(path + "L46 17")
    }

    /// Hurdles, coming closer: `on` is how far, of the 38 between two.
    fileprivate static func hurdles(_ on: Double) -> LinePose {
        var path = "M-52 18"
        for k in -1..<5 {
            let x = -52 + Double(k) * 38 + 38 - on
            guard x >= -50, x <= 40 else { continue }
            path += "L\(x) 18C\(x + 5) 18 \(x + 3) 1 \(x + 7) 1S\(x + 9) 18 \(x + 14) 18"
        }
        return LinePose(path + "L54 18")
    }

    /// A seesaw.
    fileprivate static func tip(_ a: Double) -> LinePose {
        LinePose("M-45 \(14 - 45 * a)C-20 \(14.8 - 20 * a) 20 \(14.8 + 20 * a) 45 \(14 + 45 * a)")
    }

    /// Its two ends, each with a dot on it.
    fileprivate func ends(_ size: Double = 1) -> [LineDot] {
        let points = points
        return [points[0], points[Self.joints]].map { LineDot(x: $0.x, y: $0.y, size: size) }
    }
}

// MARK: - The acts

private nonisolated extension LineAct.Step where Value == LinePose {
    static func at(_ n: Double, _ pose: LinePose, _ move: LineMove = LineMove()) -> Self {
        Self(at: n, move: move) { _, _ in pose }
    }

    static func at(_ n: Double, _ move: LineMove = LineMove(), _ pose: @escaping @Sendable (Double) -> LinePose) -> Self
    {
        Self(at: n, move: move) { n, _ in pose(n) }
    }
}

private nonisolated extension LineAct.Step where Value == [LineDot] {
    static func at(_ n: Double, _ dots: [LineDot], _ move: LineMove = LineMove()) -> Self {
        Self(at: n, move: move) { _, _ in dots }
    }

    static func at(
        _ n: Double, _ move: LineMove = LineMove(), _ dots: @escaping @Sendable (Double, LinePose) -> [LineDot]
    ) -> Self {
        Self(at: n, move: move, to: dots)
    }

    static func places(_ n: Double, _ places: [(Double, Double)], _ move: LineMove = LineMove()) -> Self {
        at(n, places.map { LineDot(x: $0.0, y: $0.1) }, move)
    }
}

private nonisolated extension [LineDot] {
    static let home = look(4, -6)

    /// Two dots side by side, looking from there.
    static func look(_ x: Double, _ y: Double, _ gap: Double = 22, slant: Double = -2) -> Self {
        [LineDot(x: x - gap / 2, y: y - slant / 2), LineDot(x: x + gap / 2, y: y + slant / 2)]
    }

    var shut: Self { map(\.shut) }
    func wide(_ size: Double) -> Self { map { LineDot(x: $0.x, y: $0.y, size: size) } }
}

nonisolated extension StatusMarkState {
    var act: LineAct { LineAct.all[self]! }
}

nonisolated extension LineAct {
    fileprivate static let all: [StatusMarkState: LineAct] = [
        .rest: rest, .sleep: sleep, .boot: wake, .think: think, .read: read, .write: write, .look: look, .test: test,
        .work: work, .help: help, .wait: wait, .ask: ask, .ship: ship, .done: done, .fail: fail, .stop: stop,
        .offline: offline,
    ]

    private static let past = LineMove(curve: .past)
    private static let still = LineMove(lag: 0, tuck: 0)

    private static let rest = LineAct(
        length: 60, still: 2, line: [.at(0, .rest)],
        dots: [.at(0, .home), .at(18, .look(13, -7)), .at(32, .look(-6, -6)), .at(44, .home)], blinks: [17, 31, 53])

    private static let sleep = LineAct(
        length: 52, still: 0,
        line: [
            .at(0, .slack), .at(2, .breath, LineMove(curve: .slow, lag: 0)),
            .at(26, .slack, LineMove(curve: .slow, lag: 0)),
        ],
        dots: [
            .at(0, .look(2, 10).shut), .at(2, .look(2, 5.6).shut, LineMove(curve: .slow)),
            .at(26, .look(2, 10).shut, LineMove(curve: .slow)),
        ])

    /// It stirs, opens one eye, and sits up as a screen comes on.
    private static let wake = LineAct(
        length: 70, still: 50,
        line: [
            .at(0, .slack), .at(16, .breath, past), .at(24, .slack),
            .at(30, .taut, LineMove(curve: .past, from: .ends)),
            .at(40, .screen, past), .at(63, .rest, LineMove(from: .ends)),
        ],
        dots: [
            .at(0, .look(2, 9).shut), .at(16, .look(2, 5).shut, past),
            .at(20, [LineDot(x: -9, y: 5, isShut: true), LineDot(x: 13, y: 4)]),
            .at(24, [LineDot(x: -9, y: 9, isShut: true), LineDot(x: 13, y: 8)]),
            .at(27, .look(4, 8)), .at(30, .look(4, -14), LineMove(curve: .past, arc: 4)),
            .at(40, .look(0, -2, 24, slant: 0)),
            .at(48, .look(9, -4, 24, slant: 0)), .at(55, .look(-8, -1, 24, slant: 0)), .at(63, .home),
        ],
        blinks: [36, 54])

    private static let think = LineAct(
        length: 64, still: 28,
        line: [
            .at(0, .rest), .at(5, LineMove(from: .left)) { .loop(min(1, $0 / 13)) },
            .at(20, .tangle, LineMove(from: .left, lag: 5)),
            .at(38, .wave, LineMove(curve: .wind, from: .right, lag: 1)),
            .at(46, .rest),
        ],
        dots: [
            .at(0, .home),
            .at(5) { n, _ in
                let u = min(1, n / 13)
                return .look(mix(-40, 42, u), -14 - 4 * sin(.pi * u), 20)
            },
            .at(20, .look(2, -27, 20)), .at(27, .look(-7, -28, 20)), .at(33, .look(8, -28, 20)),
            .at(38, .look(4, -13, 24)),
            .at(41, .look(4, -10).wide(1.3)), .at(48, .home),
        ],
        blinks: [19, 32, 56])

    private static let read = LineAct(
        length: 62, still: 14,
        line: [
            .at(0, .rest), .at(3, .book, past), .at(34, .leaf(39.01, 0), .cut), .at(35, .leaf(33, -8), .cut),
            .at(37, .leaf(17, -18), .cut), .at(39, .leaf(-13, -18), .cut), .at(41, .leaf(-32, -8), .cut),
            .at(43, .book, .cut), .at(57, .rest),
        ],
        dots: [
            .at(0, .home), .at(3, .look(-20, -19, 17, slant: 0), LineMove(arc: 6)),
            .at(11, .look(-9, -18.6, 17, slant: 0)),
            .at(15, .look(4, -18.4, 17, slant: 0)), .at(19, .look(18, -19, 17, slant: 0)),
            .at(24, .look(-19, -17.4, 17, slant: 0)),
            .at(28, .look(-4, -17, 17, slant: 0)), .at(32, .look(16, -17.6, 17, slant: 0)),
            .at(36, .look(20, -22, 17, slant: 0)),
            .at(39, .look(-12, -25, 17, slant: 0)), .at(42, .look(-20, -19, 17, slant: 0)),
            .at(48, .look(-3, -18.4, 17, slant: 0)),
            .at(52, .look(14, -19, 17, slant: 0)), .at(57, .home),
        ],
        blinks: [23, 56])

    /// Each dot in turn hops on to the next letter.
    private static let write = LineAct(
        length: 56, still: 30,
        line: [
            .at(0, .rest), .at(3, .script, LineMove(from: .left, lag: 4)),
            .at(47, .rest, LineMove(from: .right, lag: 3)),
        ],
        dots: [
            .at(0, .home), .at(3, .look(4, -20)), .places(8, [(-37.5, -13), (15, -20)], LineMove(arc: 8)),
            .places(12, [(-37.5, -13), (-16.5, -13)], LineMove(arc: 9)),
            .places(18, [(4.5, -13), (-16.5, -13)], LineMove(arc: 15)),
            .places(24, [(4.5, -13), (25.5, -13)], LineMove(arc: 15)), .at(34, .look(24, -19, 20)), .at(47, .home),
        ],
        blinks: [40])

    private static let look = LineAct(
        length: 64, still: 34,
        line: [
            .at(0, .rest), .at(3, .glass(-24, -6, tilt: 0.1), LineMove(curve: .past, from: .right)),
            .at(16, .glass(16, -10, tilt: -0.16), LineMove(curve: .past, from: .left, tuck: 0)),
            .at(28, .glass(-3, -5, tilt: 0.05), LineMove(curve: .past, from: .left, tuck: 0)),
            .at(36, .glass(-3, -3, tilt: 0.02, radius: 27.5), LineMove(curve: .past, lag: 0, tuck: 0)),
            .at(54, .rest, LineMove(from: .left)),
        ],
        dots: [
            .at(0, .home), .at(3, .look(-24, -6, 17, slant: 0)), .at(9, .look(-19, -5, 17, slant: 0)),
            .at(16, .look(16, -10, 17, slant: 0)), .at(21, .look(21, -9, 17, slant: 0)),
            .at(28, .look(-3, -4, 17, slant: 0)),
            .at(36, .look(-3, -2, 20, slant: 0).wide(1.45), past), .at(54, .home),
        ],
        blinks: [15, 33, 46])

    /// It hops over hurdles.
    private static let test = LineAct(
        length: 48, still: 13,
        line: [
            .at(0, .rest),
            .at(3, LineMove(from: .right)) { .hurdles((($0 + 3) * 38 / 8).truncatingRemainder(dividingBy: 38)) },
        ],
        dots: [
            .at(0, .home),
            .at(3) { n, _ in
                func hop(_ late: Double) -> Double {
                    let t = (n + 11 - late).truncatingRemainder(dividingBy: 8) / 4.2
                    return 21 * sin(.pi * min(1, t))
                }
                return [LineDot(x: -25, y: 6 - hop(0)), LineDot(x: -4, y: 6 - hop(4.4))]
            },
        ])

    /// It ties knots, one by one, and pulls them straight.
    private static let work = LineAct(
        length: 50, still: 20,
        line: [
            .at(0, .rest), .at(3, LineMove(tuck: 0)) { .knots(min($0, 30)) },
            .at(34, LinePose("M-50 15L50 15.1"), LineMove(curve: .wind, from: .ends, lag: 0)), .at(42, .rest),
        ],
        dots: [
            .at(0, .home), .at(3, .look(-30, -15, 18, slant: 0), LineMove(arc: 7)),
            .at(9, .look(-10, -15, 18, slant: 0), LineMove(arc: 7)),
            .at(15, .look(10, -15, 18, slant: 0), LineMove(arc: 7)),
            .at(21, .look(30, -15, 18, slant: 0), LineMove(arc: 7)),
            .at(29, .look(0, -16, slant: 0)), .at(37, .look(2, -7, 24, slant: 0).wide(1.25)), .at(42, .home),
        ],
        blinks: [28, 46])

    /// Its helpers come to sit beside it.
    private static let help: LineAct = {
        let home = [(-39.0, 0.0), (-28, 0), (28, 0), (39, 0)]
        func crew(left: Double, right: Double) -> [(Double, Double)] {
            [(-39, left), (-28, left), (28, right), (39, right)]
        }
        return LineAct(
            length: 84, still: 40, line: [.at(0, .rest), .at(3, .cups, past), .at(76, .rest)],
            dots: [
                .at(0, .home), .at(3, .look(0, -1, 13, slant: 0)), .at(12, .look(-2.5, -2, 13, slant: 0)),
                .at(18, .look(2.5, -2, 13, slant: 0)), .at(26, .look(0, -1, 13, slant: 0)),
                .at(52, .look(1.5, 0, 13, slant: 0)),
                .at(76, .home),
            ],
            blinks: [25, 60],
            helpers: [
                .places(0, crew(left: -80, right: -80)), .places(9, crew(left: 0, right: -80), past),
                .places(16, home, past),
                .places(30, [(-37, 1), (-26, 1), (28, 0), (39, 0)]),
                .places(42, [(-37, 1), (-26, 1), (26, 1), (37, 1)]),
                .places(58, home), .places(70, crew(left: -90, right: 0)), .places(73, crew(left: -90, right: -90)),
            ])
    }()

    /// It slides down a seesaw, and back.
    private static let wait: LineAct = {
        @Sendable func slide(_ n: Double, over: Double, from: Double, to: Double, side: Double) -> [LineDot] {
            let u = min(1, n / over), x = mix(from, to, u * u), bump = n > over && n < over + 4 ? 2.4 : 0
            let left = x - 5.4 - (side > 0 ? bump : 0), right = x + 5.4 + (side < 0 ? bump : 0)
            return [left, right].map { LineDot(x: $0, y: 7.6 + side * 0.2 * $0) }
        }
        return LineAct(
            length: 76, still: 22,
            line: [
                .at(0, .rest), .at(3, .tip(0.2), LineMove(curve: .past, from: .left, lag: 1)),
                .at(38, .tip(-0.2), LineMove(curve: .past, from: .right, lag: 1)), .at(70, .rest),
            ],
            dots: [
                .at(0, .home), .at(4) { n, _ in slide(n, over: 9, from: -14, to: 28, side: 1) },
                .at(39) { n, _ in slide(n, over: 10, from: 28, to: -28, side: -1) }, .at(70, .home),
            ],
            blinks: [24, 36, 60])
    }()

    /// A speech bubble that bobs until it is looked at.
    private static let ask = LineAct(
        length: 58, still: 26,
        line: [
            .at(0, .rest), .at(3, .bubble(), LineMove(curve: .past, from: .left)),
            .at(13, .bubble(up: 6, flat: 0.97), .cut),
            .at(15, .bubble(flat: 0.95), .cut), .at(17, .bubble(up: 6, flat: 0.97), .cut),
            .at(19, .bubble(flat: 0.95), .cut),
            .at(21, .bubble(), .cut),
        ],
        dots: [
            .at(0, .home), .at(3, .look(0, -6, 26, slant: 0)), .at(13, .look(0, -12, 26, slant: 0), .cut),
            .at(15, .look(0, -6, 26, slant: 0), .cut), .at(17, .look(0, -12, 26, slant: 0), .cut),
            .at(19, .look(0, -6, 26, slant: 0), .cut), .at(30, .look(-6, 2, 26, slant: 0)),
            .at(40, .look(0, -6, 26, slant: 0)),
        ],
        blinks: [39, 50])

    private static let ship = LineAct(
        length: 66, still: 14,
        line: [
            .at(0, .rest), .at(3, .plane(2, 0), LineMove(curve: .past, from: .right)), .at(18, .plane(-7, 4), still),
            .at(22, .plane(44, -24), .cut), .at(23, .plane(110, -54), .cut), .at(24, .plane(200, -92), .cut),
            .at(25, .plane(330, -150), .cut), .at(40, LinePose("M-190 20C-160 16 -130 22 -100 18"), .cut),
            .at(42, LinePose("M-90 18C-70 12 -40 22 -12 14"), .cut), .at(44, .rest, past),
        ],
        dots: [
            .at(0, .home), .at(3, .look(-32, -17, 18)), .at(18, .look(-36, -14, 18)), .at(22, .look(-24, -19, 18)),
            .at(24, .look(16, -20, 20)), .at(38, .look(-14, -8, 20)), .at(44, .home, past),
        ],
        blinks: [34, 54])

    /// The dots go to the line's two ends, and it bends until they meet.
    private static let done = LineAct(
        length: 24, still: 24, isEnd: true,
        line: [
            .at(0, .rest), .at(1, .taut, still), .at(4, .ring(27, 27), LineMove(curve: .snap, lag: 0, tuck: 0)),
            .at(11, .ring(24.6, 28.6), still), .at(12.5, .ring(27, 27), LineMove(curve: .past, lag: 0, tuck: 0)),
        ],
        dots: [.at(0, .home), .at(1, LineMove(arc: 5)) { $1.ends() }, .at(11, past) { $1.ends(1.2) }])

    /// The line snaps, and falls.
    private static let fail = LineAct(
        length: 48, still: 40, isEnd: true,
        line: [
            .at(0, .rest), .at(2, .taut, LineMove(from: .ends)), .at(6, LinePose("M-46 15L46 14.9"), .cut),
            .at(8, .slump, LineMove(lag: 3)),
        ],
        dots: [
            .at(0, .home), .at(2, .look(4, -12, 24, slant: 0).wide(1.3)), .places(9, [(-5, 18), (30, -12)]),
            .places(11, [(-7, 4), (31, 18.4)], .cut), .places(13, [(-9, 1), (34, 8)], .cut),
            .places(15, [(-11, 5), (37, 17)], .cut),
        ],
        blinks: [30], gap: { $0 < 8 ? 0 : 0.035 })

    private static let stop = LineAct(
        length: 44, still: 30, isEnd: true, line: [.at(0, .rest), .at(3, .button, past)],
        dots: [.at(0, .home), .at(3, .look(0, 0, 17, slant: 0))], blinks: [16])

    /// The line has come apart, and its halves reach for each other.
    private static let offline: LineAct = {
        let gaps = [0.14, 0.14, 0.14, 0.12, 0.1, 0.09, 0.085, 0.09, 0.085, 0.09, 0.1, 0.12, 0.14, 0.15, 0.14]
        return LineAct(
            length: 64, still: 8,
            line: [
                .at(0, .rest), .at(3, .taut, LineMove(from: .ends)), .at(14, .parted),
                .at(35, .taut, LineMove(from: .ends)),
                .at(46, .parted), .at(58, .rest),
            ],
            dots: [
                .at(0, .look(0, -6, 44, slant: 0)), .at(3, .look(0, -4, 27, slant: 0)),
                .at(14, .look(0, 1, 44, slant: 0)),
                .at(35, .look(0, -4, 27, slant: 0)), .at(46, .look(0, 1, 44, slant: 0)),
                .at(58, .look(0, -6, 44, slant: 0)),
            ],
            blinks: [24, 52], gap: { gaps[min(14, max(0, Int($0.truncatingRemainder(dividingBy: 32)) - 3))] })
    }()
}
