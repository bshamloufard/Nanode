import CoreGraphics
import Foundation

// The line and its two dots: how they bend, and how they are drawn. What
// they do for each status is in `LineActs`.
//
// All of it is in the design's own box, 120 wide and 80 high with 0,0 in
// the middle, and in drawings, of which there are twelve a second.

/// The line as it lies at one moment: a chain of joints, each with the
/// direction it takes. So from one pose to another it bends like a wire.
nonisolated struct LinePose: Equatable, Sendable {
    static let joints = 168

    /// Radians. They run on through whole turns, so a loop is a loop.
    var angles: [Double]
    var length: Double
    /// The middle of all its joints.
    var middle: CGPoint

    /// The pose that lies along a path, in SVG's words.
    init(_ path: String) {
        let points = SVGPath(path).evenly(Self.joints)
        length = points.length
        angles = []
        angles.reserveCapacity(Self.joints)
        var x = 0.0, y = 0.0
        for (p, q) in zip(points.points, points.points.dropFirst()) {
            var angle = atan2(q.y - p.y, q.x - p.x)
            if let last = angles.last { angle -= ((angle - last) / (2 * .pi)).rounded() * 2 * .pi }
            angles.append(angle)
            x += (p.x + q.x) / 2
            y += (p.y + q.y) / 2
        }
        middle = CGPoint(x: x / Double(Self.joints), y: y / Double(Self.joints))
    }

    private init(angles: [Double], length: Double, middle: CGPoint) {
        self.angles = angles
        self.length = length
        self.middle = middle
    }

    /// This pose on its way to `other`, `n` drawings after it set out.
    func bent(to other: LinePose, after n: Double, _ move: LineMove) -> LinePose {
        let f = move.curve.progress
        if f(n) == 1, f(n - move.lag) == 1 { return other }
        if n <= 0 { return self }
        // The same direction can be reached by turning either way: take the
        // shorter.
        let turns = (zip(angles, other.angles).reduce(0) { $0 + $1.1 - $1.0 } / Double(Self.joints) / (2 * .pi))
            .rounded()
        var bent = angles, mean = 0.0
        for i in 0..<Self.joints {
            let k = f(n - move.lag * move.from.wait(Double(i) / Double(Self.joints - 1)))
            mean += k
            bent[i] = mix(angles[i], other.angles[i] - turns * 2 * .pi, k)
        }
        mean /= Double(Self.joints)
        return LinePose(
            angles: bent,
            length: mix(length, other.length, mean) * (1 - move.tuck * sin(.pi * min(1, max(0, mean)))),
            middle: CGPoint(x: mix(middle.x, other.middle.x, mean), y: mix(middle.y, other.middle.y, mean)))
    }

    /// Where its joints are, from one end to the other.
    var points: [CGPoint] {
        let step = length / Double(Self.joints)
        var points = [CGPoint.zero]
        points.reserveCapacity(Self.joints + 1)
        var at = CGPoint.zero, sum = CGPoint.zero
        for angle in angles {
            let dx = step * cos(angle), dy = step * sin(angle)
            sum.x += at.x + dx / 2
            sum.y += at.y + dy / 2
            at.x += dx
            at.y += dy
            points.append(at)
        }
        let x = middle.x - sum.x / Double(Self.joints), y = middle.y - sum.y / Double(Self.joints)
        return points.map { CGPoint(x: $0.x + x, y: $0.y + y) }
    }
}

nonisolated func mix(_ a: Double, _ b: Double, _ t: Double) -> Double { a + (b - a) * t }

/// How the line, or a dot, gets from one place to the next.
nonisolated struct LineMove: Sendable {
    var curve = Curve.go
    /// The joints that leave first.
    var from = Start.middle
    /// How many drawings later the last joints leave.
    var lag = 2.0
    /// How much shorter the line is halfway.
    var tuck = 0.22
    /// How high a dot jumps on its way.
    var arc = 0.0

    static let cut = LineMove(curve: .cut)

    enum Curve: Sendable {
        case cut, go
        /// A little too far, and back.
        case past
        /// A little back first.
        case wind
        case slow
        /// Gently at first, and then shut.
        case snap

        /// How far it has come after `n` drawings.
        func progress(_ n: Double) -> Double {
            if self == .cut { return n >= 0 ? 1 : 0 }
            if n <= 0 { return 0 }
            return switch self {
            case .cut: 1
            case .go: n >= 6 ? 1 : 1 - pow(0.43, n)
            case .past: n >= 8 ? 1 : 1 - exp(-0.62 * n) * (cos(1.02 * n) + 0.32 * sin(1.02 * n))
            case .wind: n < 3 ? -0.2 * pow(n / 3, 1.6) : n >= 9 ? 1 : 1 - 1.2 * pow(0.33, n - 3)
            case .slow: n >= 9 ? 1 : (n / 9) * (n / 9) * (3 - 2 * n / 9)
            case .snap: n >= 7 ? 1 : (n / 7) * (n / 7)
            }
        }
    }

    enum Start: Sendable {
        case left, right, middle, ends

        /// How long the joint at `u` (0...1) waits, as a share of the lag.
        func wait(_ u: Double) -> Double {
            switch self {
            case .left: u
            case .right: 1 - u
            case .middle: abs(2 * u - 1)
            case .ends: 1 - abs(2 * u - 1)
            }
        }
    }
}

/// One of the dots.
nonisolated struct LineDot: Equatable, Sendable {
    var x: Double, y: Double
    var isShut = false
    var size = 1.0
}

/// One drawing of the film: the line, the agent's two dots, and those of
/// its helpers.
nonisolated struct LineDrawing: Equatable, Sendable {
    var pose: LinePose
    /// How much of the line is missing in its middle, 0...1.
    var gap = 0.0
    var dots: [LineDot]
    var helpers: [LineDot] = []

    /// The line, to be stroked. Round where it bends and sharp where it is
    /// folded. It has the same parts whatever it shows, so that iOS can take
    /// one drawing into the next (`LiveMark`).
    func line(_ scale: CGFloat, around center: CGPoint) -> CGPath {
        let p = pose.points.map { CGPoint(x: center.x + $0.x * scale, y: center.y + $0.y * scale) }
        let half = LinePose.joints / 2, missing = Int((gap * Double(half)).rounded())
        let path = CGMutablePath()
        for (first, last) in [(0, half - missing), (half + missing, LinePose.joints)] {
            path.move(to: p[first])
            var end = p[first]
            for i in 1..<half {
                let i = min(first + i, last)
                let isFold = i == last || abs(pose.angles[i] - pose.angles[i - 1]) > 0.55
                let next = isFold ? p[i] : middle(p[i], p[i + 1])
                path.addQuadCurve(to: next, control: isFold ? middle(end, p[i]) : p[i])
                end = next
            }
            path.addLine(to: p[last])
        }
        return path
    }

    /// The dots, to be filled. One that was thrown since the drawing before
    /// (`last`) is stretched along its way.
    func dots(_ scale: CGFloat, around center: CGPoint, width: CGFloat, after last: LineDrawing?) -> CGPath {
        let path = CGMutablePath()
        for (i, dot) in dots.enumerated() {
            path.addPath(Self.outline(dot, width: width, after: last?.dots[i]))
        }
        for dot in helpers { path.addPath(Self.outline(dot, width: width * 0.74, after: nil)) }
        var place = CGAffineTransform(translationX: center.x, y: center.y).scaledBy(x: scale, y: scale)
        return path.copy(using: &place) ?? path
    }

    private static func outline(_ dot: LineDot, width: Double, after last: LineDot?) -> CGPath {
        let stroke = CGMutablePath(), at = CGPoint(x: dot.x, y: dot.y)
        var thick = width * dot.size
        if dot.isShut {
            let half = width * 0.56
            stroke.move(to: CGPoint(x: at.x - half, y: at.y - width * 0.1))
            stroke.addQuadCurve(
                to: CGPoint(x: at.x + half, y: at.y - width * 0.1), control: CGPoint(x: at.x, y: at.y + width * 0.3))
            thick = width * 0.5
        } else {
            let dx = dot.x - (last?.x ?? dot.x), dy = dot.y - (last?.y ?? dot.y), way = hypot(dx, dy)
            let stretch = way > 5 ? min(width * 0.42, way * 0.16) / way : 0
            if way > 5 { thick *= 0.9 }
            stroke.move(to: CGPoint(x: at.x - dx * stretch, y: at.y - dy * stretch))
            stroke.addLine(to: CGPoint(x: at.x + dx * stretch + 0.01, y: at.y + dy * stretch))
        }
        return stroke.copy(strokingWithWidth: thick, lineCap: .round, lineJoin: .round, miterLimit: 1)
    }

    private func middle(_ a: CGPoint, _ b: CGPoint) -> CGPoint { CGPoint(x: (a.x + b.x) / 2, y: (a.y + b.y) / 2) }
}

/// As much of SVG's path as the poses are written in, as short straight
/// pieces.
private nonisolated struct SVGPath {
    private var points: [CGPoint] = []

    init(_ text: String) {
        var command: Character = "M", numbers: [Double] = [], control = CGPoint.zero
        var rest = Substring(text)
        while !rest.isEmpty {
            rest = rest.drop { $0 == " " }
            if let next = rest.first, next.isLetter {
                command = next
                rest.removeFirst()
                continue
            }
            let number = rest.prefix(1) + rest.dropFirst().prefix { $0.isNumber || $0 == "." || $0 == "e" }
            guard let value = Double(number) else { break }
            numbers.append(value)
            rest.removeFirst(number.count)
            guard numbers.count == (["C": 6, "S": 4, "H": 1, "V": 1][command] ?? 2) else { continue }
            let from = points.last ?? .zero, n = numbers
            numbers = []
            switch command {
            case "H": points.append(CGPoint(x: n[0], y: from.y))
            case "V": points.append(CGPoint(x: from.x, y: n[0]))
            case "C", "S":
                let isSmooth = command == "S", k = isSmooth ? 0 : 2
                let first =
                    isSmooth ? CGPoint(x: 2 * from.x - control.x, y: 2 * from.y - control.y) : CGPoint(x: n[0], y: n[1])
                control = CGPoint(x: n[k], y: n[k + 1])
                curve(from, first, control, CGPoint(x: n[k + 2], y: n[k + 3]))
            default: points.append(CGPoint(x: n[0], y: n[1]))
            }
        }
    }

    private mutating func curve(_ a: CGPoint, _ b: CGPoint, _ c: CGPoint, _ d: CGPoint) {
        for i in 1...40 {
            let t = Double(i) / 40, u = 1 - t
            let ka = u * u * u, kb = 3 * u * u * t, kc = 3 * u * t * t, kd = t * t * t
            points.append(
                CGPoint(x: ka * a.x + kb * b.x + kc * c.x + kd * d.x, y: ka * a.y + kb * b.y + kc * c.y + kd * d.y))
        }
    }

    /// `count` even steps along it, and how long it is.
    func evenly(_ count: Int) -> (points: [CGPoint], length: Double) {
        let pieces = zip(points, points.dropFirst()).map { hypot($1.x - $0.x, $1.y - $0.y) }
        let length = pieces.reduce(0, +)
        var even: [CGPoint] = [], piece = 0, before = 0.0
        for i in 0...count {
            let at = length * Double(i) / Double(count)
            while piece < pieces.count - 1, before + pieces[piece] < at {
                before += pieces[piece]
                piece += 1
            }
            let t = pieces[piece] > 0 ? min(1, (at - before) / pieces[piece]) : 0
            even.append(
                CGPoint(
                    x: mix(points[piece].x, points[piece + 1].x, t), y: mix(points[piece].y, points[piece + 1].y, t)))
        }
        return (even, length)
    }
}
