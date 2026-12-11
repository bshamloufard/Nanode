import Foundation
import Metal
import simd
import Testing

/// The status mark's model, against the approved prototype
/// (Status language 2, third pass).
///
/// The golden numbers were computed by the prototype's own renderer
/// (`knot2.js`): for each pose, weighted sums of every block's centre,
/// half-sizes, turn and palette weights, and of both frames. A port that
/// drifts in any constant, ease or order changes them.
struct StatusMarkModelTests {
    struct Case {
        var state: StatusMarkState, t: Double, helpers: Int, sums: [Double]
        init(_ state: StatusMarkState, _ t: Double, _ helpers: Int, _ sums: [Double]) {
            self.state = state; self.t = t; self.helpers = helpers; self.sums = sums
        }
    }

    struct Morph {
        var from: StatusMarkState, at: Double, to: StatusMarkState, u: Double, sums: [Double]
        init(_ from: StatusMarkState, _ at: Double, _ to: StatusMarkState, _ u: Double, _ sums: [Double]) {
            self.from = from; self.at = at; self.to = to; self.u = u; self.sums = sums
        }
    }

    static func sums(_ p: MarkPose) -> [Double] {
        var c = 0.0, h = 0.0, r = 0.0, w = 0.0
        let axes = SIMD3<Double>(1, 2, 3)
        for i in 0..<6 {
            let b = p.blocks[i], k = Double(i + 1)
            c += k * simd_dot(b.box.c, axes)
            h += k * simd_dot(b.box.h, axes)
            r += k * b.turn
            for n in 0..<6 { w += k * Double(n + 1) * b.tone.weights[n] }
        }
        let q4 = SIMD4<Double>(1, 2, 3, 4)
        return [c, h, r, w, simd_dot(p.q.vector, q4), simd_dot(p.lq.vector, q4), p.dx]
    }

    static func close(_ a: [Double], _ b: [Double]) -> Bool {
        zip(a, b).allSatisfy { abs($0 - $1) <= 1e-9 * max(1, abs($1)) }
    }

    static let cases: [Case] = [
        Case(.rest, -0.004, 0, [4.44000000000, 10.8000000000, 0.00000000000, 42.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.rest, 0, 0, [4.44000000000, 10.8000000000, 0.00000000000, 42.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.rest, 0.37, 0, [4.44000000000, 10.8000000000, 0.00000000000, 42.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.rest, 1.23, 0, [4.44000000000, 10.8000000000, 0.00000000000, 42.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.rest, 2.9, 0, [4.44000000000, 10.8000000000, 0.00000000000, 42.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.rest, 7.77, 0, [4.44000000000, 10.8000000000, 0.00000000000, 42.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.boot, -0.004, 0, [5.94000000000, 9.00000000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.boot, 0, 0, [5.94000000000, 9.00000000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.boot, 0.37, 0, [4.72144477147, 10.8000000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.boot, 1.23, 0, [7.23000000000, 10.8000000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.boot, 2.9, 0, [4.37995080175, 10.7813180272, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.boot, 7.77, 0, [3.66450915634, 10.5587361820, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.think, -0.004, 0, [4.44000000000, 10.8000000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.think, 0, 0, [4.44000000000, 10.8000000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.think, 0.37, 0, [4.44000000000, 10.8000000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.think, 1.23, 0, [4.44000000000, 10.8000000000, -0.122617919911, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.think, 2.9, 0, [4.44000000000, 10.8000000000, 0.589048622548, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.think, 7.77, 0, [4.44000000000, 10.8000000000, -1.23547385194, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.work, -0.004, 0, [4.62000000000, 8.64000000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.work, -0.004, 2, [8.71500000000, 14.8500000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.work, -0.004, 3, [25.1250000000, 18.9900000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.work, 0, 0, [4.62000000000, 8.64000000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.work, 0, 2, [8.71500000000, 14.8500000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.work, 0, 3, [25.1250000000, 18.9900000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.work, 0.37, 0, [2.46000000000, 8.64000000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.work, 0.37, 2, [6.55500000000, 14.8500000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.work, 0.37, 3, [18.6450000000, 18.9900000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.work, 1.23, 0, [6.06000000000, 8.64000000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.work, 1.23, 2, [20.2350000000, 14.8500000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.work, 1.23, 3, [32.3250000000, 18.9900000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.work, 2.9, 0, [3.90000000000, 8.64000000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.work, 2.9, 2, [20.2350000000, 14.8500000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.work, 2.9, 3, [28.0050000000, 18.9900000000, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.work, 7.77, 0, [6.65725846226, 8.85951377692, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.work, 7.77, 2, [22.9922584623, 15.0695137769, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.work, 7.77, 3, [36.7158029406, 19.2095137769, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.write, -0.004, 0, [-2.93199765597, 4.86000000000, 0.00000000000, 21.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.write, 0, 0, [-2.93199765597, 4.86000000000, 0.00000000000, 21.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.write, 0.37, 0, [-2.38022545161, 5.41177220436, 0.00000000000, 21.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.write, 1.23, 0, [-0.370811583700, 7.42118607227, 0.00000000000, 21.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.write, 2.9, 0, [-2.26881000741, 5.52318764856, 0.00000000000, 21.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.write, 7.77, 0, [-2.24366573318, 5.54833192279, 0.00000000000, 21.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.wait, -0.004, 0, [2.94000000000, 8.10000000000, 0.00000000000, 40.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.wait, 0, 0, [2.94000000000, 8.10000000000, 0.00000000000, 40.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.wait, 0.37, 0, [3.79749594336, 8.31437398584, 0.00000000000, 40.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.wait, 1.23, 0, [4.86000000000, 8.58000000000, 0.00000000000, 40.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.wait, 2.9, 0, [6.06694634150, 9.06000000000, 0.00000000000, 40.0000000000, 4.00765560973, 4.00000000000, 0.00000000000]),
        Case(.wait, 7.77, 0, [3.90000000000, 8.34000000000, 0.00000000000, 40.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Case(.ask, -0.004, 0, [-2.93199765597, 9.42000000000, 0.00000000000, 84.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.ask, 0, 0, [-2.93199765597, 9.42000000000, 0.00000000000, 84.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.ask, 0.37, 0, [-2.93199765597, 9.42000000000, 0.00000000000, 84.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.ask, 1.23, 0, [-2.93199765597, 9.42000000000, 0.00000000000, 84.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.ask, 2.9, 0, [-2.93199765597, 9.42000000000, 0.00000000000, 84.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.ask, 7.77, 0, [-2.93199765597, 9.42000000000, 0.00000000000, 84.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.done, -0.004, 0, [-7.01158072173, 11.9100000000, 0.00000000000, 105.000000000, 4.05224751800, 4.05224751800, 0.00000000000]),
        Case(.done, 0, 0, [-7.01158072173, 11.9100000000, 0.00000000000, 105.000000000, 4.05224751800, 4.05224751800, 0.00000000000]),
        Case(.done, 0.37, 0, [-7.01158072173, 11.9100000000, 0.00000000000, 105.000000000, 4.05224751800, 4.05224751800, 0.00000000000]),
        Case(.done, 1.23, 0, [-7.01158072173, 11.9100000000, 0.00000000000, 105.000000000, 4.05224751800, 4.05224751800, 0.00000000000]),
        Case(.done, 2.9, 0, [-7.01158072173, 11.9100000000, 0.00000000000, 105.000000000, 4.05224751800, 4.05224751800, 0.00000000000]),
        Case(.done, 7.77, 0, [-7.01158072173, 11.9100000000, 0.00000000000, 105.000000000, 4.05224751800, 4.05224751800, 0.00000000000]),
        Case(.fail, -0.004, 0, [-1.98017066346, 9.02000000000, 0.00000000000, 126.000000000, 4.05224751800, 4.05224751800, 0.00000000000]),
        Case(.fail, 0, 0, [-1.98017066346, 9.02000000000, 0.00000000000, 126.000000000, 4.05224751800, 4.05224751800, 0.00000000000]),
        Case(.fail, 0.37, 0, [-1.98017066346, 9.02000000000, 0.00000000000, 126.000000000, 4.05224751800, 4.05224751800, 0.00000000000]),
        Case(.fail, 1.23, 0, [-1.98017066346, 9.02000000000, 0.00000000000, 126.000000000, 4.05224751800, 4.05224751800, 0.00000000000]),
        Case(.fail, 2.9, 0, [-1.98017066346, 9.02000000000, 0.00000000000, 126.000000000, 4.05224751800, 4.05224751800, 0.00000000000]),
        Case(.fail, 7.77, 0, [-1.98017066346, 9.02000000000, 0.00000000000, 126.000000000, 4.05224751800, 4.05224751800, 0.00000000000]),
        Case(.stop, -0.004, 0, [0.708002344029, 8.34000000000, 0.00000000000, 42.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.stop, 0, 0, [0.708002344029, 8.34000000000, 0.00000000000, 42.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.stop, 0.37, 0, [0.708002344029, 8.34000000000, 0.00000000000, 42.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.stop, 1.23, 0, [0.708002344029, 8.34000000000, 0.00000000000, 42.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.stop, 2.9, 0, [0.708002344029, 8.34000000000, 0.00000000000, 42.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.stop, 7.77, 0, [0.708002344029, 8.34000000000, 0.00000000000, 42.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.offline, -0.004, 0, [0.428002344029, 5.10000000000, 0.00000000000, 63.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.offline, 0, 0, [0.428002344029, 5.10000000000, 0.00000000000, 63.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.offline, 0.37, 0, [0.428002344029, 5.10000000000, 0.00000000000, 63.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.offline, 1.23, 0, [0.428002344029, 5.10000000000, 0.00000000000, 63.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.offline, 2.9, 0, [0.428002344029, 5.10000000000, 0.00000000000, 63.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
        Case(.offline, 7.77, 0, [0.428002344029, 5.10000000000, 0.00000000000, 63.0000000000, 2.43344946607, 2.43344946607, 0.00000000000]),
    ]

    static let morphs: [Morph] = [
        Morph(.work, 0.5, .done, 0.3, [11.4391680403, 14.3465874377, 0.00000000000, 30.0720000000, 4.01726522486, 4.01726522486, 0.00000000000]),
        Morph(.work, 1.1, .ask, 0.55, [16.6785852250, 10.6332630512, 0.00000000000, 61.0365000000, 3.08299314221, 3.08299314221, 0.00000000000]),
        Morph(.work, 2, .fail, 0.7, [9.51020709550, 9.22577557704, 0.00000000000, 114.660000000, 4.05826659660, 4.05826659660, 0.00000000000]),
        Morph(.think, 1.5, .work, 0.45, [3.78270262021, 9.97475629226, -0.0000417077896682, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Morph(.wait, 3, .fail, 0.6, [-1.14206472592, 9.12762960180, 0.00000000000, 103.984000000, 3.98520917443, 4.06192461226, 0.00000000000]),
        Morph(.boot, 0.9, .think, 0.2, [11.6570170837, 10.5198208987, 0.00000000000, 21.0000000000, 4.00000000000, 4.00000000000, 0.00000000000]),
        Morph(.write, 1, .stop, 0.9, [0.705885514577, 8.34005071375, 0.00000000000, 41.9160000000, 2.43344946607, 2.43344946607, 0.00000000000]),
    ]

    @Test(arguments: cases)
    func poseMatchesThePrototype(_ c: Case) {
        let got = Self.sums(c.state.pose(at: c.t, helpers: c.helpers))
        #expect(Self.close(got, c.sums), "\(c.state) at \(c.t) with \(c.helpers): \(got) vs \(c.sums)")
    }

    @Test(arguments: morphs)
    func morphMatchesThePrototype(_ m: Morph) {
        let a = m.from.pose(at: m.at, helpers: 2), b = m.to.pose(at: m.u * MarkPose.morphDuration)
        let got = Self.sums(MarkPose.morph(from: a, to: b, progress: m.u))
        #expect(Self.close(got, m.sums), "\(m.from) to \(m.to) at \(m.u): \(got) vs \(m.sums)")
    }

    @Test func referenceBoundsMatchThePrototype() {
        let rb = MarkCamera.reference
        #expect(abs(rb.cx - (-0.127279220614)) < 1e-9)
        #expect(abs(rb.cy - (-0.0489897948557)) < 1e-9)
        #expect(abs(rb.span - 1.82895234128) < 1e-9)
    }

    @Test func aMixedRampMatchesThePrototype() {
        var tone = MarkTone.blue
        tone.weights = SIMD8(0.25, 0, 0, 0.75, 0, 0, 0, 0)
        let ramp = MarkPalette.ramp(of: tone)
        let want: [Double] = [0.524871766567, 0.0494204089046, 0.0455110371113, 0.654871761799, 0.0549115687609, 0.0505678206682, 0.842484652996, 0.0174429230392, 0.0772118046880, 0.947729289532, -0.00140715204179, 0.0380948893726]
        for j in 0..<4 {
            for k in 0..<3 {
                // The prototype resolves into 32-bit floats.
                #expect(abs(ramp[j][k] - want[j * 3 + k]) < 1e-6)
            }
        }
    }

    // MARK: Blocks never cross

    /// The prototype's check: in every frame of every loop (12 s at 60 fps,
    /// working with 0 to 3 helpers), no two visible blocks overlap by more
    /// than a hair, unless one is wholly inside the other (out of sight).
    @Test(arguments: StatusMarkState.allCases)
    func blocksNeverCross(_ state: StatusMarkState) {
        for helpers in state == .work ? [0, 1, 2, 3] : [0] {
            var worst = 0.0, at = 0.0
            for f in 0..<720 {
                let t = Double(f) / 60
                let d = Self.worstCrossing(state.pose(at: t, helpers: helpers))
                if d > worst { worst = d; at = t }
            }
            #expect(worst == 0, "\(state) +\(helpers): blocks cross by \(worst) at \(at) s")
        }
    }

    static func worstCrossing(_ p: MarkPose) -> Double {
        let eps = 0.012
        /// A block turned about the upright axis is measured by the square that holds it.
        func held(_ b: MarkBlock) -> MarkBox {
            let c = abs(cos(b.turn)), s = abs(sin(b.turn))
            return MarkBox(c: b.box.c, h: [b.box.h.x * c + b.box.h.y * s, b.box.h.x * s + b.box.h.y * c, b.box.h.z])
        }
        func inside(_ a: MarkBox, _ b: MarkBox) -> Bool {
            (0..<3).allSatisfy { abs(a.c[$0] - b.c[$0]) + a.h[$0] <= b.h[$0] + 1e-6 }
        }
        var worst = 0.0
        for i in 0..<6 {
            for j in (i + 1)..<6 {
                let a = held(p.blocks[i]), b = held(p.blocks[j])
                if a.h.min() < 0.004 || b.h.min() < 0.004 || inside(a, b) || inside(b, a) { continue }
                var d = Double.infinity
                for k in 0..<3 {
                    let o = a.h[k] + b.h[k] - abs(a.c[k] - b.c[k])
                    d = min(d, o)
                }
                if d > eps { worst = max(worst, d) }
            }
        }
        return worst
    }

    // MARK: Time

    /// A frame's timestamp can be a little earlier than the change of state
    /// (the prototype once froze on that). Every state is defined there.
    @Test(arguments: StatusMarkState.allCases)
    func everyPoseIsDefinedForAnyTime(_ state: StatusMarkState) {
        let times: [Double] = [-1, -1.0 / 60, -0.004, -1e-9, 0, 1e-9, 0.5, 3.7, 1234.5678]
        for t in times {
            for helpers in 0...3 {
                let p = state.pose(at: t, helpers: helpers)
                let finite = Self.sums(p).allSatisfy(\.isFinite)
                    && (0..<6).allSatisfy { p.blocks[$0].box.h.min() >= 0 }
                #expect(finite, "\(state) at \(t)")
            }
        }
    }

    /// What holds still holds still; what loops moves; what settles stops.
    @Test(arguments: StatusMarkState.allCases)
    func motionMatchesThePoses(_ state: StatusMarkState) {
        let frames = (0..<240).map { Self.sums(state.pose(at: Double($0) / 60, helpers: 2)) }
        let changes = zip(frames, frames.dropFirst()).filter { !Self.close($0, $1) }.count
        switch state.motion {
        case .still: #expect(changes == 0)
        case .loops: #expect(changes > 30)
        case .settles(let after):
            #expect(changes > 0)
            let late = (0..<60).map { Self.sums(state.pose(at: after + Double($0) / 60)) }
            #expect(late.allSatisfy { Self.close($0, late[0]) })
        }
    }

    /// A morph starts where the old pose was and ends on the new one. (A
    /// block that is arriving waits, at no size, where it will stand.)
    @Test func morphEndsOnItsTarget() {
        func same(_ a: MarkPose, _ b: MarkPose) -> Bool {
            (0..<6).allSatisfy { i in
                let x = a.blocks[i], y = b.blocks[i]
                let near = simd_distance(x.box.c, y.box.c) < 1e-12 && simd_distance(x.box.h, y.box.h) < 1e-12
                    && abs(x.turn - y.turn) < 1e-12 && simd_distance(x.tone.weights, y.tone.weights) < 1e-12
                return x.box.isGone && y.box.isGone || near
            } && abs(a.dx - b.dx) < 1e-12 && simd_distance(a.q.vector, b.q.vector) < 1e-9
        }
        for a in StatusMarkState.allCases {
            for b in StatusMarkState.allCases where a != b {
                let pa = a.pose(at: 1.3, helpers: 1), pb = b.pose(at: 0.4, helpers: 2)
                #expect(same(MarkPose.morph(from: pa, to: pb, progress: 0), pa), "\(a) to \(b) at 0")
                #expect(same(MarkPose.morph(from: pa, to: pb, progress: 1), pb), "\(a) to \(b) at 1")
            }
        }
    }

    // MARK: The shader

    /// The shader is compiled by the device at run time: it must compile,
    /// with both functions.
    @Test func theShaderCompiles() throws {
        let device = try #require(MTLCreateSystemDefaultDevice())
        let library = try device.makeLibrary(source: StatusMarkShader.source, options: nil)
        #expect(Set(library.functionNames) == ["markVertex", "markFragment"])
    }
}
