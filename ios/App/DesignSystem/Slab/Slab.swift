import SwiftUI
import simd

/// A solid slab with something live on its face: one of the status mark's
/// blocks, grown to hold a thing.
///
/// Its side is lit by the mark's light and shaded along the mark's quiet
/// grey (exception 6 in `docs/ios-colour.md`). Facing the reader it has no
/// side to see, and is as flat as any card. The face is content and is not
/// shaded.
///
/// It takes the whole space it is offered, and a pose's centre is in that
/// space. The face is given its pose's size, which may well be more.
struct Slab<Face: View>: View {
    let pose: SlabPose
    @ViewBuilder var face: Face

    var body: some View {
        Color.clear
            .overlay(alignment: .topLeading) {
                face
                    .frame(width: pose.size.width, height: pose.size.height, alignment: .topLeading)
                    // One layer, so the corners are one clip on the whole
                    // picture. Clipped piece by piece, SwiftUI loses what is
                    // drawn over a platform view near the edge.
                    .compositingGroup()
                    .clipShape(.rounded(pose.radius))
                    .modifier(FaceInPlace(pose: pose))
            }
            // Over the face: none of the side is ever in front of it, and
            // its rim is drawn along the face's cut edges.
            .overlay {
                SlabEdge(pose: pose)
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
            }
    }
}

/// Puts the face's picture where the face is.
private struct FaceInPlace: ViewModifier, Animatable {
    var pose: SlabPose

    var animatableData: SlabPose {
        get { pose }
        set { pose = newValue }
    }

    func body(content: Content) -> some View {
        content.transformEffect(pose.placement)
    }
}

/// The slab's side, all the way round: the part of it that can be seen, and
/// the rim where it meets the face.
private struct SlabEdge: View, Animatable {
    var pose: SlabPose
    @Environment(\.pixelLength) private var pixel

    var animatableData: SlabPose {
        get { pose }
        set { pose = newValue }
    }

    var body: some View {
        Canvas { context, _ in draw(in: context) }
    }

    /// The logo's light (`MarkCamera.light`), in page axes. It is fixed to
    /// the page, so a slab that turns is lit as it turns.
    private static let light = SIMD3<Double>(
        simd_dot(MarkCamera.light, MarkCamera.right),
        simd_dot(MarkCamera.light, MarkCamera.down),
        simd_dot(MarkCamera.light, MarkCamera.eye))

    private func draw(in context: GraphicsContext) {
        guard pose.depth > 0.1, pose.size.width > 1, pose.size.height > 1 else { return }
        let outline = Outline(size: pose.size, radius: pose.radius)
        let half = pose.turned([0, 0, pose.depth / 2])
        let points = outline.points.map { pose.turned([$0.x, $0.y, 0]) }
        let depths = points.map(\.z)
        let far = depths.min() ?? 0, span = max((depths.max() ?? 0) - far, 0.0001)
        // How near the reader a point of the edge is, 0...1.
        func near(_ p: SIMD3<Double>) -> Double { span > 1 ? (p.z - far) / span : 0.5 }
        func at(_ p: SIMD3<Double>, _ side: Double) -> CGPoint {
            CGPoint(x: pose.centre.x + p.x + side * half.x, y: pose.centre.y + p.y + side * half.y)
        }

        let count = points.count
        let normals = points.indices.map { i in
            let along = simd_normalize(outline.points[(i + 1) % count] - outline.points[i])
            return pose.turned([along.y, -along.x, 0])
        }
        func light(_ normal: SIMD3<Double>) -> Double { max(0, simd_dot(normal, Self.light)) * 0.79 }
        // How far the light falls across the page from the face to the back.
        let back = SIMD2(half.x, half.y)
        let deep = simd_length(back)

        for i in points.indices {
            let next = (i + 1) % count
            let a = points[i], b = points[next]
            let straight = simd_distance(a, b) > 8
            // Round a corner the light turns with the edge, and does not
            // step from one piece to the next.
            let from = straight ? light(normals[i]) : light(simd_normalize(normals[(i + count - 1) % count] + normals[i]))
            let to = straight ? from : light(simd_normalize(normals[i] + normals[next]))
            // A straight side is brighter towards the reader, as a block's
            // face is.
            let steps = straight ? 6 : 1
            let gradient = Gradient(stops: (0...steps).map { k in
                let t = Double(k) / Double(steps)
                return Gradient.Stop(
                    color: Self.shade(lit: from + (to - from) * t, near: near(a + (b - a) * t)), location: t)
            })
            // One shade all the way from the front to the back: the
            // gradient runs square to that, however the piece is slanted.
            var across = SIMD2(b.x - a.x, b.y - a.y)
            if deep > 0.01 {
                let out = back / deep
                across -= out * simd_dot(across, out)
            }
            let start = at(a, 0)
            let shading = GraphicsContext.Shading.linearGradient(
                gradient, startPoint: start, endPoint: CGPoint(x: start.x + across.x, y: start.y + across.y))

            // Where the side runs out of sight its lines thin out with it.
            let seen = min(max(0, normals[i].z) * pose.depth / 2, 1)
            if seen > 0 {
                var side = Path()
                side.addLines([at(a, 1), at(b, 1), at(b, -1), at(a, -1)])
                side.closeSubpath()
                context.fill(side, with: shading)
                // Over the seam to the next one.
                context.stroke(side, with: shading, lineWidth: 0.6 * seen)
            }
            var rim = Path()
            rim.move(to: at(a, 1))
            rim.addLine(to: at(b, 1))
            // Where none of it shows, the outline every surface has.
            if seen < 1 { context.stroke(rim, with: .color(Palette.hairline), lineWidth: 1.5 * pixel) }
            if seen > 0 { context.stroke(rim, with: shading, lineWidth: seen) }
        }
    }

    private static let ramp = MarkPalette.ramp(of: .quiet)

    /// The mark's shading (`StatusMarkShader`): how much light a face
    /// takes, spread a little either way along it.
    private static func shade(lit: Double, near: Double) -> Color {
        let spread = min(lit, 0.25)
        let t = lit - spread + 2 * spread * pow(min(max(near, 0), 1), 1 / 1.7)
        let lab: SIMD3<Double>
        if t < 0.5 { lab = ramp[1] + (ramp[2] - ramp[1]) * (t / 0.5) }
        else { lab = ramp[2] + (ramp[3] - ramp[2]) * min(1, (t - 0.5) / 0.5) }
        return Color(lab: lab)
    }

    /// The app's rounded rectangle about its centre, as straight pieces,
    /// clockwise: the edge is cut from the same outline as the faces.
    private struct Outline {
        var points: [SIMD2<Double>] = []

        init(size: CGSize, radius: Double) {
            let rect = CGRect(x: -size.width / 2, y: -size.height / 2, width: size.width, height: size.height)
            var last = SIMD2<Double>.zero
            func add(_ p: SIMD2<Double>) {
                if let previous = points.last, simd_distance(previous, p) < 0.01 { return }
                points.append(p)
            }
            func vector(_ p: CGPoint) -> SIMD2<Double> { [p.x, p.y] }
            RoundedRectangle.rounded(radius).path(in: rect).forEach { element in
                switch element {
                case .move(let to), .line(let to):
                    last = vector(to)
                    add(last)
                case .quadCurve(let to, let control):
                    let from = last, c = vector(control), end = vector(to)
                    for k in 1...5 {
                        let t = Double(k) / 5, u = 1 - t
                        add(from * (u * u) + c * (2 * u * t) + end * (t * t))
                    }
                    last = end
                case .curve(let to, let one, let two):
                    let from = last, c1 = vector(one), c2 = vector(two), end = vector(to)
                    for k in 1...5 {
                        let t = Double(k) / 5, u = 1 - t
                        let near = from * (u * u * u) + c1 * (3 * u * u * t)
                        add(near + c2 * (3 * u * t * t) + end * (t * t * t))
                    }
                    last = end
                case .closeSubpath:
                    break
                }
            }
            if let first = points.first, let end = points.last, simd_distance(first, end) < 0.01 { points.removeLast() }
        }
    }
}

private extension Color {
    /// An OKLab colour, held inside sRGB.
    init(lab: SIMD3<Double>) {
        let l = pow(lab.x + 0.3963377774 * lab.y + 0.2158037573 * lab.z, 3)
        let m = pow(lab.x - 0.1055613458 * lab.y - 0.0638541728 * lab.z, 3)
        let s = pow(lab.x - 0.0894841775 * lab.y - 1.2914855480 * lab.z, 3)
        func clip(_ value: Double) -> Double { min(max(value, 0), 1) }
        self.init(
            .sRGBLinear,
            red: clip(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s),
            green: clip(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s),
            blue: clip(-0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s))
    }
}
