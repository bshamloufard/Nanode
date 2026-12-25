import SwiftUI

/// The line where nothing can play it: on the Lock Screen and in the
/// Dynamic Island. iOS keeps such a view as a recording. All it can do is
/// take a path from where it was to where it is, once per update, so each
/// update brings the line's next drawing.
struct StatusMarkStill: View {
    var state: StatusMarkState
    var drawing: LineDrawing
    var size: LineSize

    var body: some View {
        ZStack {
            PointPath(path: size.line(drawing))
                .stroke(state.color, style: StrokeStyle(lineWidth: size.stroke, lineCap: .round, lineJoin: .round))
            PointPath(path: size.dots(drawing)).fill(Palette.text)
        }
        .frame(width: size.box.width, height: size.box.height)
        .clipped()
    }
}

nonisolated extension StatusMarkState {
    /// The drawing for the `n`th thing that happened in this status.
    func beat(_ n: Int) -> LineDrawing {
        let beats: [Double] =
            switch self {
            case .boot: [50, 58]
            case .think: [12, 28]
            case .read: [14, 22]
            case .write: [16, 22, 30]
            case .look: [12, 25, 34]
            case .test: [13, 17]
            case .work: [13, 19, 27]
            case .wait: [22, 50]
            case .rest, .sleep, .help, .ask, .ship, .done, .fail, .stop, .offline: [act.still]
            }
        return act.drawing(beats[(n % beats.count + beats.count) % beats.count])
    }
}

/// A path that goes point by point into the next with the same parts.
nonisolated struct PointPath: Shape {
    var points: [CGPoint]
    private let parts: [CGPathElementType]

    init(path: CGPath) {
        var points: [CGPoint] = [], parts: [CGPathElementType] = []
        path.applyWithBlock { element in
            let count =
                switch element.pointee.type {
                case .moveToPoint, .addLineToPoint: 1
                case .addQuadCurveToPoint: 2
                case .addCurveToPoint: 3
                default: 0
                }
            points += (0..<count).map { element.pointee.points[$0] }
            parts.append(element.pointee.type)
        }
        self.points = points
        self.parts = parts
    }

    var animatableData: Points {
        get { Points(points) }
        set { points = newValue.all }
    }

    func path(in rect: CGRect) -> Path {
        Path { path in
            var next = points.makeIterator()
            func point() -> CGPoint { next.next() ?? .zero }
            for part in parts {
                switch part {
                case .moveToPoint: path.move(to: point())
                case .addLineToPoint: path.addLine(to: point())
                case .addQuadCurveToPoint:
                    let control = point()
                    path.addQuadCurve(to: point(), control: control)
                case .addCurveToPoint:
                    let first = point(), second = point()
                    path.addCurve(to: point(), control1: first, control2: second)
                default: path.closeSubpath()
                }
            }
        }
    }

    struct Points: VectorArithmetic {
        var all: [CGPoint]
        init(_ all: [CGPoint]) { self.all = all }

        static var zero: Points { Points([]) }
        static func + (a: Points, b: Points) -> Points { combine(a, b) { $0 + $1 } }
        static func - (a: Points, b: Points) -> Points { combine(a, b) { $0 - $1 } }
        mutating func scale(by k: Double) { all = all.map { CGPoint(x: $0.x * k, y: $0.y * k) } }
        var magnitudeSquared: Double { all.reduce(0) { $0 + $1.x * $1.x + $1.y * $1.y } }

        /// Of two that are not as long, what one lacks counts as zero.
        private static func combine(_ a: Points, _ b: Points, _ f: (Double, Double) -> Double) -> Points {
            Points(
                (0..<max(a.all.count, b.all.count)).map { i in
                    let p = i < a.all.count ? a.all[i] : .zero, q = i < b.all.count ? b.all[i] : .zero
                    return CGPoint(x: f(p.x, q.x), y: f(p.y, q.y))
                })
        }
    }
}
