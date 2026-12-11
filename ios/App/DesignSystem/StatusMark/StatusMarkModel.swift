import simd

// The status mark's model: three square blocks drawn in the style of the
// app icon's mark (its camera, its light, its shaded faces), never as the
// mark itself. Every state is a pure function from time to a pose, and a
// change of state morphs out of what was on screen.
//
// Nothing here draws or allocates per frame: a pose is a value with fixed
// storage, and the shapes are built once. The numbers are the approved
// prototype's (Status language 2, third pass) and are kept exactly; the
// renderer (`StatusMarkRenderer`) only reads poses.

// MARK: - States

/// What a status mark says. Each state is one story the three blocks tell.
nonisolated enum StatusMarkState: String, CaseIterable, Sendable, Hashable {
    /// Grey cube of three layers, still: nothing is running.
    case rest
    /// "Getting ready": plates land on a pile that sinks to make room.
    case boot
    /// A puzzle cube whose layers turn a quarter at a time.
    case think
    /// Three blocks hop round four places; helpers ride on them.
    case work
    /// Three lines written in turn, then cleared.
    case write
    /// "Waiting on a task": a sand timer, turned over when it runs out.
    case wait
    /// "Your turn": an exclamation mark whose point hops.
    case ask
    /// A check that lands once.
    case done
    /// A cross that lands once with one shake.
    case fail
    /// A stop square.
    case stop
    /// A broken line: the machine cannot be reached.
    case offline

    /// How the state moves once it has formed.
    nonisolated enum Motion: Sendable, Equatable {
        /// One pose for ever.
        case still
        /// Moves until this many seconds into the state, then holds.
        case settles(after: Double)
        /// Moves for as long as the state lasts.
        case loops
    }

    var motion: Motion {
        switch self {
        case .rest, .done, .stop, .offline: .still
        // The cross lands, shakes once between 0.7 s and 1.2 s, and holds.
        case .fail: .settles(after: MarkStates.shakeEnd)
        case .boot, .think, .work, .write, .wait, .ask: .loops
        }
    }

    /// The moment that stands for the state when nothing may move (Reduce
    /// Motion): the frame that says the most on its own.
    var stillTime: Double {
        switch self {
        case .rest, .stop, .offline, .ask: 0
        case .boot: 0.27
        case .think: MarkStates.settle + 0.26
        case .work: 0.38
        case .write: 1.6
        case .wait: MarkStates.sip * 1.5
        case .done, .fail: 2
        }
    }

    /// The pose `t` seconds into the state. Defined for any `t`, including
    /// a little before zero (a frame's timestamp can precede the change).
    /// `helpers` (0...3) ride on the working blocks; other states ignore it.
    func pose(at t: Double, helpers: Int = 0) -> MarkPose {
        switch self {
        case .rest: MarkStates.pose(MarkShapes.cube, .grey)
        case .boot: MarkStates.pile(at: t)
        case .think: MarkStates.puzzle(at: t)
        case .work: MarkStates.ring(at: t, helpers: helpers)
        case .write: MarkStates.lines(at: t)
        case .wait: MarkStates.timer(at: t)
        case .ask: MarkStates.bang(at: t)
        case .done: MarkStates.pose(MarkShapes.check, .green)
        case .fail: MarkStates.cross(at: t)
        case .stop: MarkStates.pose(MarkShapes.square, .grey)
        case .offline: MarkStates.pose(MarkShapes.dash, .quiet)
        }
    }

    /// The state's still frame.
    func still(helpers: Int = 0) -> MarkPose { pose(at: stillTime, helpers: helpers) }
}

// MARK: - A pose

/// A box: a centre and half-sizes, square to its shape's frame.
nonisolated struct MarkBox: Sendable, Equatable {
    var c: SIMD3<Double>
    var h: SIMD3<Double>

    static let none = MarkBox(c: .zero, h: .zero)

    /// The box with these six faces.
    static func span(_ x0: Double, _ x1: Double, _ y0: Double, _ y1: Double, _ z0: Double, _ z1: Double) -> MarkBox {
        MarkBox(c: [(x0 + x1) / 2, (y0 + y1) / 2, (z0 + z1) / 2], h: [(x1 - x0) / 2, (y1 - y0) / 2, (z1 - z0) / 2])
    }

    /// A box kept wholly inside this one, out of sight.
    func within(_ margin: Double) -> MarkBox { MarkBox(c: c, h: h - margin) }

    func moved(_ d: SIMD3<Double>) -> MarkBox { MarkBox(c: c + d, h: h) }

    /// A box too thin to draw: it is arriving or leaving.
    var isGone: Bool { h.min() == 0 }
}

/// One block of a pose: a box, a turn about the frame's upright axis, and
/// the mix of palettes its faces are shaded with.
nonisolated struct MarkBlock: Sendable, Equatable {
    var box: MarkBox
    /// Radians about the frame's z axis: how a puzzle cube's layer twists.
    var turn: Double = 0
    var tone: MarkTone
}

/// Everything one frame of a mark needs: the frame the blocks are square
/// to, the frame the light is fixed to, six blocks (three that make the
/// shape and three for helpers), and a sideways shake.
nonisolated struct MarkPose: Sendable {
    /// The blocks' frame.
    var q: simd_quatd
    /// The light's frame: the light turns with the shape unless a state
    /// says otherwise (the sand timer turns over under a still light).
    var lq: simd_quatd
    var blocks: InlineArray<6, MarkBlock>
    /// Sideways shake, in the shape's units.
    var dx: Double

    /// The pose `u` (0...1) of the way from `a` to `b`. The second block
    /// leads, then the third, then the first; helpers move with the second.
    /// A block that is arriving or leaving grows or shrinks where the other
    /// one stands.
    static func morph(from a: MarkPose, to b: MarkPose, progress u: Double) -> MarkPose {
        let e = MarkEase.inOut(u)
        var out = MarkPose(q: MarkQuat.slerp(a.q, b.q, e), lq: MarkQuat.slerp(a.lq, b.lq, e), blocks: a.blocks, dx: a.dx + (b.dx - a.dx) * u)
        for i in 0..<6 {
            let x = a.blocks[i], y = b.blocks[i]
            let k = MarkEase.inOut(MarkEase.clamp01((u - morphDelay[i]) / (1 - 0.12)))
            let xs = x.box.isGone && !y.box.isGone ? MarkBox(c: y.box.c, h: .zero) : x.box
            let ys = y.box.isGone && !x.box.isGone ? MarkBox(c: x.box.c, h: .zero) : y.box
            out.blocks[i] = MarkBlock(
                box: MarkBox(c: xs.c + (ys.c - xs.c) * k, h: xs.h + (ys.h - xs.h) * k),
                turn: x.turn + (y.turn - x.turn) * k,
                tone: x.tone.mixed(with: y.tone, e))
        }
        return out
    }

    /// How long a morph takes, in seconds.
    static let morphDuration: Double = 0.8
    private static let morphDelay: InlineArray<6, Double> = [0.12, 0, 0.06, 0, 0, 0]
}

/// The mix of palettes a block is shaded with: one palette, or several
/// part way through a morph.
nonisolated struct MarkTone: Sendable, Equatable {
    /// Weights by `MarkPalette.Name`, in its order.
    var weights: SIMD8<Double>

    init(_ name: MarkPalette.Name) {
        var w = SIMD8<Double>.zero
        w[name.rawValue] = 1
        weights = w
    }

    static let blue = MarkTone(.blue)
    static let grey = MarkTone(.grey)
    static let quiet = MarkTone(.quiet)
    static let amber = MarkTone(.amber)
    static let green = MarkTone(.green)
    static let red = MarkTone(.red)

    /// `e` of the way to `other`. A weight too small to see is dropped.
    func mixed(with other: MarkTone, _ e: Double) -> MarkTone {
        var t = self
        let v = weights + (other.weights - weights) * e
        t.weights = v.replacing(with: 0, where: v .<= 1e-4)
        return t
    }
}

// MARK: - The camera

/// The app icon's camera and light. Page x runs along `right`, page y down
/// along `down`; the eye looks back along `eye`.
nonisolated enum MarkCamera {
    private static let r2 = 0.5.squareRoot(), r6 = 1 / 6.0.squareRoot(), r3 = 1 / 3.0.squareRoot()
    static let right = SIMD3<Double>(r2, -r2, 0)
    static let down = SIMD3<Double>(r6, r6, -2 * r6)
    static let up = -down
    static let eye = SIMD3<Double>(r3, r3, r3)
    static let light = SIMD3<Double>(0.316, 0, 0.949)

    /// The bounds on the page of the mark as it is on the app icon. A status
    /// mark is drawn the size the icon's mark would be, and every shape is
    /// centred where the icon's mark is centred. The mark itself is never
    /// drawn.
    static let reference: MarkBounds = {
        let mark: [MarkBox] = [(1, 0, 2), (2, 1, 0), (0, 2, 1)].map { o, w, th in
            var h = SIMD3<Double>.zero, c = SIMD3<Double>.zero
            h[o] = 0.5; h[w] = 0.56; h[th] = 0.2; c[o] = 0.3
            return MarkBox(c: c, h: h)
        }
        return MarkBounds(frame: MarkQuat.identity, boxes: mark)
    }()

    /// How much larger than its nominal size a mark's drawing is: the
    /// timer and the signs reach past the icon mark's bounds.
    static let pad: Double = 1.9
}

/// A shape's bounds on the page.
nonisolated struct MarkBounds: Sendable {
    var cx: Double, cy: Double, w: Double, h: Double
    var span: Double { max(w, h) }

    init(frame q: simd_quatd, boxes: [MarkBox]) {
        var x0 = Double.infinity, y0 = Double.infinity, x1 = -Double.infinity, y1 = -Double.infinity
        for b in boxes {
            for k in 0..<8 {
                let corner = b.c + SIMD3(k & 1 != 0 ? 1 : -1, k & 2 != 0 ? 1 : -1, k & 4 != 0 ? 1 : -1) * b.h
                let p = simd_act(q, corner)
                let x = simd_dot(p, MarkCamera.right), y = simd_dot(p, MarkCamera.down)
                x0 = min(x0, x); x1 = max(x1, x); y0 = min(y0, y); y1 = max(y1, y)
            }
        }
        cx = (x0 + x1) / 2; cy = (y0 + y1) / 2; w = x1 - x0; h = y1 - y0
    }
}

// MARK: - Shapes

/// A frame and three boxes square to it, moved so that the shape sits in
/// the middle of its slot.
nonisolated struct MarkShape: Sendable {
    var q: simd_quatd
    var boxes: InlineArray<3, MarkBox>
    var shift: SIMD3<Double>

    /// `frameOf`, when given, is what is centred instead of the boxes.
    init(_ q: simd_quatd, _ boxes: InlineArray<3, MarkBox>, frameOf: [MarkBox]? = nil) {
        let bb = MarkBounds(frame: q, boxes: frameOf ?? [boxes[0], boxes[1], boxes[2]])
        let ref = MarkCamera.reference
        let page = MarkCamera.right * (ref.cx - bb.cx) + MarkCamera.down * (ref.cy - bb.cy)
        self.q = q
        shift = simd_act(q.inverse, page)
        var moved = boxes
        for i in 0..<3 { moved[i] = boxes[i].moved(shift) }
        self.boxes = moved
    }
}

/// The three frames, and every shape.
nonisolated enum MarkShapes {
    private static let tilt = 28 * Double.pi / 180
    /// The mark's own grid: blocks that stand on the ground.
    static let grid = MarkQuat.identity
    /// The ground tipped up toward the eye: x runs down to the right, y
    /// down to the left.
    static let diagonal = simd_quatd(angle: -tilt, axis: MarkCamera.right)
    /// The same plane turned an eighth: x runs right, y runs down the page.
    static let sign = diagonal * simd_quatd(angle: -Double.pi / 4, axis: [0, 0, 1])

    // The ground: four places in a square, three blocks.
    static let pitch = 0.72, foot = 0.3
    static let cell: InlineArray<4, SIMD2<Double>> = [[-pitch / 2, -pitch / 2], [pitch / 2, -pitch / 2], [pitch / 2, pitch / 2], [-pitch / 2, pitch / 2]]
    /// Half the height of each block at work.
    static let high: InlineArray<3, Double> = [0.1, 0.16, 0.22]
    static func tile(_ x: Double, _ y: Double, _ hz: Double, _ lift: Double) -> MarkBox {
        .span(x - foot, x + foot, y - foot, y + foot, lift, lift + 2 * hz)
    }
    static let home = MarkShape(
        grid, [tile(cell[0].x, cell[0].y, high[0], 0), tile(cell[1].x, cell[1].y, high[1], 0), tile(cell[2].x, cell[2].y, high[2], 0)],
        frameOf: (0..<4).map { tile(cell[$0].x, cell[$0].y, 0.16, 0) })

    // The puzzle cube: three layers with a hair of space between them.
    static let layer = 0.28, gap = 0.03, side = 0.46
    static func slot(_ k: Double) -> Double { k * (layer + gap) }
    static func slice(_ z0: Double, _ tall: Double, _ k: Double = 1) -> MarkBox {
        let s = side * k
        return .span(-s, s, -s, s, z0, z0 + tall)
    }
    /// Block 0 is the top layer.
    static let cube = MarkShape(grid, [slice(slot(2), layer), slice(slot(1), layer), slice(slot(0), layer)])

    // Signs: flat pieces on the tipped plane.
    /// Half the thickness of a sign, half the width of a stroke.
    static let thick = 0.13, stroke = 0.2
    /// On `sign`: u to the right, v up the page.
    static func uv(_ u0: Double, _ u1: Double, _ v0: Double, _ v1: Double) -> MarkBox {
        .span(u0, u1, -v1, -v0, -thick, thick)
    }
    static let stem = uv(-stroke, stroke, -0.26, 0.98), point = uv(-stroke, stroke, -0.98, -0.58)
    static let bang = MarkShape(sign, [point, stem, stem.within(0.04)])
    static let lines = MarkShape(sign, [uv(-0.84, 0.84, 0.4, 0.68), uv(-0.84, 0.84, -0.14, 0.14), uv(-0.84, 0.1, -0.68, -0.4)])
    static let dash = MarkShape(sign, [uv(-0.9, -0.42, -0.11, 0.11), uv(-0.24, 0.24, -0.11, 0.11), uv(0.42, 0.9, -0.11, 0.11)])
    // On `diagonal`, "up and to the right" is -y and "up and to the left" is -x.
    private static let long = MarkBox.span(-2 * stroke, 0, -1.72, 0, -thick, thick)
    private static let short = MarkBox.span(-0.98, -2 * stroke, -2 * stroke, 0, -thick, thick)
    static let check = MarkShape(diagonal, [short, long, long.within(0.04)])
    private static let arm = 0.98
    static let cross = MarkShape(diagonal, [
        .span(-stroke, stroke, stroke, arm, -thick, thick),
        .span(-arm, arm, -stroke, stroke, -thick, thick),
        .span(-stroke, stroke, -arm, -stroke, -thick, thick),
    ])
    /// A stop square: three strips, flush.
    private static let sq = 0.6
    static let square = MarkShape(sign, [uv(-sq, sq, sq / 3, sq), uv(-sq, sq, -sq / 3, sq / 3), uv(-sq, sq, -sq, -sq / 3)])

    // The sand timer: a store above, a pile below, and a neck between them.
    // What leaves the store joins the pile, so the neck rides up.
    static let glassWidth = 0.37, glassHeight = 1.04, glassFull = 0.44, glassLow = 0.12, neck = 0.17
    static func glass(_ k: Double) -> InlineArray<3, MarkBox> {
        let low = glassLow + (glassFull - glassLow) * k, up = glassFull - (glassFull - glassLow) * k
        let gw = glassWidth, gh = glassHeight
        return [
            .span(-gw, gw, -gw, gw, gh - up, gh),
            .span(-neck, neck, -neck, neck, low, gh - up),
            .span(-gw, gw, -gw, gw, 0, low),
        ]
    }
    static let timer = MarkShape(grid, glass(0), frameOf: [.span(-glassWidth, glassWidth, -glassWidth, glassWidth, 0, glassHeight)])
}

// MARK: - How each state moves

nonisolated enum MarkStates {
    /// A pose of `shape` in one tone; the boxes default to the shape's own.
    /// `riders` fill the three helper places, in `MarkTone.blue`.
    static func pose(
        _ shape: MarkShape, _ tone: MarkTone, boxes: InlineArray<3, MarkBox>? = nil,
        riders: InlineArray<3, MarkBox> = [.none, .none, .none], riderCount: Int = 0
    ) -> MarkPose {
        let b = boxes ?? shape.boxes
        var blocks = InlineArray<6, MarkBlock>(repeating: MarkBlock(box: .none, tone: tone))
        for i in 0..<3 {
            blocks[i] = MarkBlock(box: b[i], tone: tone)
            if i < riderCount { blocks[3 + i] = MarkBlock(box: riders[i], tone: .blue) }
        }
        return MarkPose(q: shape.q, lq: shape.q, blocks: blocks, dx: 0)
    }

    // Working: three blocks, four places; each block in turn hops into the
    // empty place. A helper is a small cube riding on a block.
    static let beat = 0.42
    /// Half the side of a helper's cube.
    static let mote = 0.115

    static func ring(at t: Double, helpers: Int) -> MarkPose {
        let t = max(0, t)
        let m = Int((t / beat).rounded(.down))
        let u = (t - Double(m) * beat) / beat
        let e = MarkEase.inOut(MarkEase.seg(u, 0, 0.8)), air = sin(Double.pi * MarkEase.seg(u, 0, 0.8))
        let mover = ((2 - m) % 3 + 3) % 3
        let shift = MarkShapes.home.shift
        var boxes: InlineArray<3, MarkBox> = [.none, .none, .none]
        var riders: InlineArray<3, MarkBox> = [.none, .none, .none]
        for j in 0..<3 {
            let at = (j + (m + j) / 3) % 4
            let from = MarkShapes.cell[at], to = MarkShapes.cell[(at + 1) % 4]
            let moving = j == mover
            let k = moving ? e : 0, lift = moving ? 0.36 * air : 0
            let hz = MarkShapes.high[j] * (moving ? 1 + 0.12 * air : 1)
            let x = from.x + (to.x - from.x) * k, y = from.y + (to.y - from.y) * k
            boxes[j] = MarkShapes.tile(x, y, hz, lift).moved(shift)
            riders[j] = MarkBox(c: [x + shift.x, y + shift.y, lift + 2 * hz + shift.z + mote], h: [mote, mote, mote])
        }
        return pose(MarkShapes.home, .blue, boxes: boxes, riders: riders, riderCount: min(3, max(0, helpers)))
    }

    // Getting ready: plates keep arriving. One lands on the pile; the pile
    // sinks by one to make room; the next lands.
    static let land = 0.8, drop = 0.5

    static func pile(at t: Double) -> MarkPose {
        let t = max(0, t)
        let m = Int((t / land).rounded(.down)), u = t / land - Double(m)
        let inc = (3 - m % 3) % 3, low = (inc + 2) % 3, up = (inc + 1) % 3
        let size = MarkEase.out(MarkEase.seg(u, 0, 0.2)), fall = MarkEase.in(MarkEase.seg(u, 0.12, 0.5))
        let sink = MarkEase.inOut(MarkEase.seg(u, 0.56, 0.98))
        let layer = MarkShapes.layer, down = (layer + MarkShapes.gap) * sink
        // The middle of the arriving plate, which grows where it appears and then falls.
        let mid = MarkShapes.slot(2) + drop * (1 - fall) - down + layer / 2
        var boxes: InlineArray<3, MarkBox> = [.none, .none, .none]
        boxes[inc] = MarkShapes.slice(mid - layer / 2 * size, layer * size, size)
        boxes[up] = MarkShapes.slice(MarkShapes.slot(1) - down, layer)
        // The lowest plate goes into the ground.
        boxes[low] = MarkShapes.slice(0, layer * (1 - sink))
        let shift = MarkShapes.cube.shift
        for i in 0..<3 { boxes[i] = boxes[i].moved(shift) }
        return pose(MarkShapes.cube, .blue, boxes: boxes)
    }

    // Thinking: a puzzle cube. Its layers are turned a quarter at a time,
    // then the whole cube is turned. No layer turns until the cube has formed.
    static let quarter = Double.pi / 2, think = 2.7, settle = 0.85

    static func puzzle(at t: Double) -> MarkPose {
        let u = t < settle ? -1 : (t - settle).truncatingRemainder(dividingBy: think)
        func turn(_ a: Double) -> Double { MarkEase.inOut(MarkEase.seg(u, a, a + 0.52)) * quarter }
        // A square layer looks the same every quarter turn.
        func near(_ a: Double) -> Double { a - quarter * (a / quarter + 0.5).rounded(.down) }
        let all = turn(1.92)
        let turns: InlineArray<3, Double> = [turn(0) + turn(1.28), -turn(0.64), -turn(1.28)]
        var p = pose(MarkShapes.cube, .blue)
        for i in 0..<3 { p.blocks[i].turn = near(turns[i] + all) }
        return p
    }

    // Writing: three lines written one after another, then cleared.
    static func lines(at t: Double) -> MarkPose {
        let u = MarkEase.frac(t / 2.4), back = MarkEase.inOut(MarkEase.seg(u, 0.86, 1))
        var boxes = MarkShapes.lines.boxes
        for i in 0..<3 {
            let k = MarkEase.out(MarkEase.seg(u, 0.04 + Double(i) * 0.2, 0.3 + Double(i) * 0.2)) * (1 - back)
            boxes[i] = grown(boxes[i], k)
        }
        return pose(MarkShapes.lines, .blue, boxes: boxes)
    }

    /// A line written from its left end, `k` of the way.
    private static func grown(_ b: MarkBox, _ k: Double) -> MarkBox {
        let len = max(2 * b.h.y, 2 * b.h.x * k), x0 = b.c.x - b.h.x
        return MarkBox(c: [x0 + len / 2, b.c.y, b.c.z], h: [len / 2, b.h.y, b.h.z])
    }

    // Waiting on a task: a sand timer. The store runs down into the pile a
    // measure at a time; when it has run out the timer is turned over.
    static let sips = 4, sip = 0.62, turnOver = 0.9
    static let waitPeriod = Double(sips) * sip + turnOver + 0.2

    static func timer(at t: Double) -> MarkPose {
        let u = max(0, t).truncatingRemainder(dividingBy: waitPeriod)
        let g = min(sips, Int((u / sip).rounded(.down)))
        let partial = g < sips ? MarkEase.inOut(MarkEase.seg(u / sip - Double(g), 0.12, 0.8)) : 0
        let run = min(1, (Double(g) + partial) / Double(sips))
        let start = Double(sips) * sip + 0.08
        let over = simd_quatd(angle: -Double.pi * MarkEase.inOut(MarkEase.seg(u, start, start + turnOver)), axis: MarkCamera.right)
        // Turned about its own middle.
        let shape = MarkShapes.timer
        let mid = shape.shift + SIMD3(0, 0, MarkShapes.glassHeight / 2), back = simd_act(over.inverse, mid)
        var boxes = MarkShapes.glass(run)
        for i in 0..<3 { boxes[i] = boxes[i].moved(shape.shift - mid + back) }
        var p = pose(shape, .grey, boxes: boxes)
        // The neck is the task, which is what is live.
        p.blocks[1].tone = .blue
        // The light stays where it was while the timer turns.
        p.q = over
        return p
    }

    // Your turn: an exclamation mark; its point hops twice, then waits.
    static func bang(at t: Double) -> MarkPose {
        let u = MarkEase.frac(t / 3) * 3
        func hop(_ a: Double) -> Double {
            let v = MarkEase.seg(u, a, a + 0.3)
            return v > 0 && v < 1 ? sin(Double.pi * v) : 0
        }
        var p = pose(MarkShapes.bang, .amber)
        p.blocks[0].box.c.y -= 0.17 * (hop(0.9) + hop(1.25))
        return p
    }

    // Failed: a cross that shakes once as it lands.
    static let shakeEnd = 1.2

    static func cross(at t: Double) -> MarkPose {
        var p = pose(MarkShapes.cross, .red)
        let v = MarkEase.seg(t, 0.7, shakeEnd)
        p.dx = v > 0 && v < 1 ? 0.07 * sin(v * Double.pi * 5) * (1 - v) : 0
        return p
    }
}

// MARK: - Easing and quaternions

nonisolated enum MarkEase {
    static func clamp01(_ u: Double) -> Double { min(1, max(0, u)) }
    /// Cubic in-out.
    static func inOut(_ u: Double) -> Double { u < 0.5 ? 4 * u * u * u : 1 - pow(-2 * u + 2, 3) / 2 }
    /// Cubic out.
    static func out(_ u: Double) -> Double { 1 - pow(1 - u, 3) }
    /// Quadratic in.
    static func `in`(_ u: Double) -> Double { u * u }
    /// Where `t` is between `a` and `b`, clamped to 0...1.
    static func seg(_ t: Double, _ a: Double, _ b: Double) -> Double { clamp01((t - a) / (b - a)) }
    static func frac(_ u: Double) -> Double { u - u.rounded(.down) }
}

nonisolated enum MarkQuat {
    static let identity = simd_quatd(ix: 0, iy: 0, iz: 0, r: 1)

    /// Spherical interpolation along the shorter arc, renormalised.
    static func slerp(_ a: simd_quatd, _ b: simd_quatd, _ t: Double) -> simd_quatd {
        var bv = b.vector, d = simd_dot(a.vector, b.vector)
        if d < 0 { bv = -bv; d = -d }
        let ka: Double, kb: Double
        if d > 0.9995 {
            ka = 1 - t; kb = t
        } else {
            let th = acos(d), s = sin(th)
            ka = sin((1 - t) * th) / s; kb = sin(t * th) / s
        }
        return simd_quatd(vector: simd_normalize(a.vector * ka + bv * kb))
    }
}
