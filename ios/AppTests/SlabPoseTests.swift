import CoreGraphics
import simd
import Testing

/// The machine's block on the page: where a picture laid on its face ends
/// up.
struct SlabPoseTests {
    private func pose(yaw: Double = 0, pitch: Double = 0, tip: Double = 0, roll: Double = 0) -> SlabPose {
        SlabPose(centre: CGPoint(x: 200, y: 400), size: CGSize(width: 300, height: 200), depth: 30,
                 yaw: yaw, pitch: pitch, tip: tip, roll: roll)
    }

    private func near(_ a: CGPoint, _ b: CGPoint) -> Bool { abs(a.x - b.x) < 0.01 && abs(a.y - b.y) < 0.01 }

    @Test func facingTheReaderAFaceIsItself() {
        let place = pose().placement
        #expect(near(CGPoint.zero.applying(place), CGPoint(x: 50, y: 300)))
        #expect(near(CGPoint(x: 300, y: 200).applying(place), CGPoint(x: 350, y: 500)))
    }

    /// At the logo's angle the three directions of a block are equally
    /// short, as they are in the mark.
    @Test func theLogosAngleIsIsometric() {
        let logo = pose(yaw: SlabPose.logoYaw, pitch: SlabPose.logoPitch)
        let lengths = [SIMD3<Double>(1, 0, 0), [0, 1, 0], [0, 0, 1]].map { axis in
            let p = logo.turned(axis)
            return (p.x * p.x + p.y * p.y).squareRoot()
        }
        #expect(lengths.allSatisfy { abs($0 - (2.0 / 3).squareRoot()) < 0.001 })
    }
}
