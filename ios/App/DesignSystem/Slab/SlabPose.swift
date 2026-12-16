import SwiftUI
import simd

/// How a slab stands on the page: which way it is turned, where and how
/// big.
///
/// It is drawn as the app's mark is, without perspective. A face seen that
/// way is its own picture put through an affine transform, so a live view
/// (a web page) stands on it at any angle, stays sharp, and
/// takes touches where they land.
///
/// One vector, so that a slab on its way from one pose to another is always
/// a pose too.
///
/// Page axes: x right, y down, z towards the reader.
nonisolated struct SlabPose: VectorArithmetic, Sendable {
    private var v: SIMD16<Double>

    /// The logo's angle: a vertical face turned 45° and seen from 35° above.
    static let logoYaw: Double = 45
    static let logoPitch: Double = 35.264

    /// - Parameters:
    ///   - yaw: round its upright axis, in degrees. Positive turns the
    ///     front to the right.
    ///   - pitch: how far above it the eye is.
    ///   - tip: how far it has fallen on its back. At 90 it lies, front up.
    ///   - roll: in the plane of the page, clockwise.
    init(centre: CGPoint, size: CGSize, depth: CGFloat, radius: CGFloat = Radius.card,
         yaw: Double = 0, pitch: Double = 0, tip: Double = 0, roll: Double = 0) {
        v = SIMD16(yaw, pitch, tip, roll, centre.x, centre.y, size.width, size.height, depth, radius, 0, 0, 0, 0, 0, 0)
    }

    var yaw: Double { v[0] }
    var pitch: Double { v[1] }
    var tip: Double { v[2] }
    var roll: Double { v[3] }
    var centre: CGPoint { CGPoint(x: v[4], y: v[5]) }
    var size: CGSize { CGSize(width: max(0, v[6]), height: max(0, v[7])) }
    var depth: Double { max(0, v[8]) }
    var radius: Double { max(0, v[9]) }

    // MARK: Turning it

    /// A direction of the slab, as the page has it.
    func turned(_ p: SIMD3<Double>) -> SIMD3<Double> {
        func spin(_ a: Double, _ b: Double, _ degrees: Double) -> (Double, Double) {
            let r = degrees * .pi / 180
            return (a * cos(r) - b * sin(r), a * sin(r) + b * cos(r))
        }
        var p = p
        (p.y, p.z) = spin(p.y, p.z, tip)
        (p.z, p.x) = spin(p.z, p.x, yaw)
        (p.z, p.y) = spin(p.z, p.y, pitch)
        (p.x, p.y) = spin(p.x, p.y, roll)
        return p
    }

    /// Takes a picture of `size`, its corner at the page's corner, onto the
    /// face. At rest, facing the reader, it lands on whole points.
    var placement: CGAffineTransform {
        let x = turned([1, 0, 0]), y = turned([0, 1, 0]), out = turned([0, 0, depth / 2])
        let w = size.width / 2, h = size.height / 2
        return CGAffineTransform(
            a: x.x, b: x.y, c: y.x, d: y.y,
            tx: centre.x + out.x - w * x.x - h * y.x,
            ty: centre.y + out.y - w * x.y - h * y.y)
    }

    // MARK: VectorArithmetic

    static let zero = SlabPose(v: .zero)
    private init(v: SIMD16<Double>) { self.v = v }
    static func + (a: Self, b: Self) -> Self { Self(v: a.v + b.v) }
    static func - (a: Self, b: Self) -> Self { Self(v: a.v - b.v) }
    mutating func scale(by rhs: Double) { v *= rhs }
    var magnitudeSquared: Double { (v * v).sum() }
}
