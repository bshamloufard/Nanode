import SwiftUI
import simd

/// The status mark for a place that cannot draw frames: a widget or a Live
/// Activity.
///
/// iOS keeps such a view as a recording and plays it without the app, so
/// there is no display link and no Metal. What it can do is move a path
/// from where it was to where it is. So this draws the same poses
/// (`MarkPose`) as the faces the eye sees, each a path with the shader's
/// own ramp for its fill, and a new pose turns the blocks from the old one
/// into it.
struct StatusMarkFaces: View {
    var pose: MarkPose
    var size: CGFloat

    var body: some View {
        ZStack {
            ForEach(MarkDrawing(pose).faces) { face in
                MarkFacePath(corners: face.corners)
                    .fill(LinearGradient(stops: face.stops, startPoint: face.start, endPoint: face.end))
                    .zIndex(face.depth)
            }
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

nonisolated extension StatusMarkState {
    /// The pose for the `n`th thing that happened in this state: the frames
    /// of its loop in which every block has come to a place, one after the
    /// other, so that each update is one clean move of the blocks.
    func beat(_ n: Int, loop: WorkLoop) -> MarkPose {
        func turn(_ count: Int) -> Int { (n % count + count) % count }
        let at: Double = switch self {
        // A plate over the pile, and down on it.
        case .boot: MarkStates.land * (turn(2) == 0 ? 0.34 : 0.53)
        // Each layer half way round a quarter turn, then the whole cube.
        case .think: MarkStates.settle + 0.26 + 0.64 * Double(turn(4))
        // One line, two, three.
        case .write: [0.72, 1.2, 1.8][turn(3)]
        case .wait: MarkStates.sip * (Double(turn(MarkStates.sips)) + 0.9)
        case .work:
            switch loop {
            case .round: MarkStates.beat * Double(turn(12))
            case .tower: Double(turn(21) / 7) * MarkStates.trip + (Double(turn(7)) + 0.98) * MarkStates.move
            case .press: MarkStates.rise + MarkStates.hit * Double(turn(4)) + 0.46
            case .sort: Double(turn(6) / 3) * MarkStates.sortHalf + (Double(turn(3)) + 0.99) * MarkStates.swap
            }
        case .rest, .ask, .done, .fail, .stop, .offline: stillTime()
        }
        return pose(at: at, loop: loop)
    }
}

/// A pose as flat faces on the page, in units of the mark's slot.
nonisolated struct MarkDrawing {
    struct Face: Identifiable {
        /// Block and axis: the same face of the same block in every pose, so
        /// that it moves and is never swapped.
        var id: Int
        var corners: MarkCorners
        var start: UnitPoint, end: UnitPoint
        var stops: [Gradient.Stop]
        /// Larger is nearer the eye.
        var depth: Double
    }

    private(set) var faces: [Face] = []

    init(_ pose: MarkPose) {
        let order = Self.order(pose)
        for i in 0..<6 {
            let block = pose.blocks[i]
            let q = block.turn == 0 ? pose.q : pose.q * simd_quatd(angle: block.turn, axis: [0, 0, 1])
            for axis in 0..<3 {
                faces.append(Self.face(axis, of: block, i, q: q, pose: pose, depth: Double(order[i])))
            }
        }
    }

    /// The side of `block` across `axis` that faces the eye, shaded as
    /// `StatusMarkShader` shades it.
    private static func face(_ axis: Int, of block: MarkBlock, _ index: Int, q: simd_quatd, pose: MarkPose, depth: Double) -> Face {
        let ref = MarkCamera.reference
        func page(_ v: SIMD3<Double>) -> SIMD2<Double> {
            SIMD2(simd_dot(v, MarkCamera.right), simd_dot(v, MarkCamera.down)) / ref.span
        }
        var axes: InlineArray<3, SIMD3<Double>> = [.zero, .zero, .zero]
        for k in 0..<3 {
            var e = SIMD3<Double>.zero
            e[k] = 1
            axes[k] = simd_act(q, e)
        }
        let normal = simd_dot(axes[axis], MarkCamera.eye) >= 0 ? axes[axis] : -axes[axis]
        let h = block.box.h, b = axis == 0 ? 1 : 0, c = axis == 2 ? 1 : 2

        let middle = page(simd_act(pose.q, block.box.c) + normal * h[axis] + MarkCamera.right * pose.dx) - SIMD2(ref.cx, ref.cy) / ref.span
        let u = page(axes[b] * h[b]), v = page(axes[c] * h[c])

        // How far along the ramp a point of the face is: `ramp.x` of the way
        // along one side and `ramp.y` along the other, from its middle.
        let long = smooth(0.08, (h[b] - h[c]) / max(h[b], h[c], 1e-4))
        let ramp = SIMD2(
            long * (2 * smooth(0.14, simd_dot(axes[b], MarkCamera.eye)) - 1),
            (1 - long) * (2 * smooth(0.14, simd_dot(axes[c], MarkCamera.eye)) - 1))
        // The same on the page: the direction it grows in, and how fast.
        let det = u.x * v.y - u.y * v.x
        var start = middle, end = middle + SIMD2(0, 1e-3)
        if abs(det) > 1e-9 {
            let g = SIMD2(v.y * ramp.x - u.y * ramp.y, u.x * ramp.y - v.x * ramp.x) / (2 * det)
            let length = simd_length_squared(g)
            if length > 1e-9 {
                start = middle - g * (0.5 / length)
                end = middle + g * (0.5 / length)
            }
        }

        let light = max(0, simd_dot(normal, simd_act(pose.lq, MarkCamera.light))) * 0.79
        let half = min(light, 0.25)
        let palette = MarkPalette.ramp(of: block.tone)
        let bend = axis == 2 ? 1 : 1 / 1.7
        return Face(
            id: index * 3 + axis,
            corners: MarkCorners(middle - u - v, middle + u - v, middle + u + v, middle - u + v),
            start: UnitPoint(x: start.x + 0.5, y: start.y + 0.5), end: UnitPoint(x: end.x + 0.5, y: end.y + 0.5),
            stops: [0, 0.12, 0.35, 0.65, 1].map { at in
                Gradient.Stop(color: MarkPalette.color(palette, at: light - half + 2 * half * pow(at, bend)), location: at)
            },
            depth: depth)
    }

    private static func smooth(_ edge: Double, _ x: Double) -> Double {
        let t = MarkEase.clamp01((x + edge) / (2 * edge))
        return t * t * (3 - 2 * t)
    }

    /// Each block's place from back to front. The blocks are square to one
    /// frame, so of two that are apart along an axis, the one on the eye's
    /// side of the gap is in front; one inside another is behind it.
    private static func order(_ pose: MarkPose) -> InlineArray<6, Int> {
        let eye = simd_act(pose.q.inverse, MarkCamera.eye)
        func isBehind(_ a: MarkBox, _ b: MarkBox) -> Bool {
            var behind = false
            for k in 0..<3 {
                let apart = a.h[k] + b.h[k] - 1e-6, d = (b.c[k] - a.c[k]) * (eye[k] < 0 ? -1 : 1)
                if d >= apart { behind = true }
                if -d >= apart { return false }
            }
            return behind || (a.h.max() < b.h.max() && all(abs(a.c - b.c) .<= b.h - a.h))
        }
        var out: InlineArray<6, Int> = [0, 0, 0, 0, 0, 0]
        var left = Array(0..<6)
        for place in 0..<6 {
            let next = left.first { i in
                !left.contains { $0 != i && isBehind(pose.blocks[$0].box, pose.blocks[i].box) }
            } ?? left[0]
            out[next] = place
            left.removeAll { $0 == next }
        }
        return out
    }
}

/// The four corners of a face, from the middle of the mark's slot.
nonisolated struct MarkCorners: Animatable, Equatable, Sendable {
    var a: CGPoint, b: CGPoint, c: CGPoint, d: CGPoint

    init(_ a: SIMD2<Double>, _ b: SIMD2<Double>, _ c: SIMD2<Double>, _ d: SIMD2<Double>) {
        self.a = CGPoint(x: a.x, y: a.y)
        self.b = CGPoint(x: b.x, y: b.y)
        self.c = CGPoint(x: c.x, y: c.y)
        self.d = CGPoint(x: d.x, y: d.y)
    }

    var animatableData: AnimatablePair<AnimatablePair<CGPoint.AnimatableData, CGPoint.AnimatableData>, AnimatablePair<CGPoint.AnimatableData, CGPoint.AnimatableData>> {
        get { .init(.init(a.animatableData, b.animatableData), .init(c.animatableData, d.animatableData)) }
        set {
            a.animatableData = newValue.first.first
            b.animatableData = newValue.first.second
            c.animatableData = newValue.second.first
            d.animatableData = newValue.second.second
        }
    }
}

/// A face as a path. `corners` are in units of the slot the path fills.
nonisolated struct MarkFacePath: Shape {
    var corners: MarkCorners

    var animatableData: MarkCorners.AnimatableData {
        get { corners.animatableData }
        set { corners.animatableData = newValue }
    }

    func path(in rect: CGRect) -> Path {
        func place(_ p: CGPoint) -> CGPoint { CGPoint(x: rect.midX + p.x * rect.width, y: rect.midY + p.y * rect.height) }
        return Path { path in
            path.addLines([place(corners.a), place(corners.b), place(corners.c), place(corners.d)])
            path.closeSubpath()
        }
    }
}
