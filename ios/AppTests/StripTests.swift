import CoreGraphics
import Foundation
import Testing

/// The strips the glass is drawn from are the same, byte for byte, as when
/// each pixel was worked out by itself.
@Suite struct StripTests {
    private static let heights: [CGFloat] = [1, 2, 667, 844, 873.6, 874, 956]

    private func bytes(_ image: CGImage?) throws -> Data {
        let image = try #require(image), data = try #require(image.dataProvider?.data)
        return data as Data
    }

    /// Open, on the way, pulled, over the whole page, and with older lines gone soft.
    private var holes: [[GlassHole]] {
        var all: [[GlassHole]] = [[], [GlassHole(from: 163, to: 475, clear: 1)], [GlassHole(from: -60, to: 934, clear: 0.7, fades: 0.3)]]
        for height: CGFloat in [667, 874] {
            for row in MachineRow.allCases {
                var rows = MachineRows()
                rows.fit(CGSize(width: 402, height: height), safeTop: height == 667 ? 20 : 59)
                rows.part(at: row)
                rows.setFlow(0.8)
                for frame in 0..<60 {
                    if frame == 20 { rows.setWhole(true) }
                    if frame == 40 { rows.setAsks(true) }
                    rows.step(1 / 60)
                    all.append(rows.holes(arrived: CGFloat(frame) / 30))
                }
            }
        }
        return all
    }

    @Test func theMachinesGlassIsTheSame() throws {
        for height in Self.heights {
            for holes in holes {
                let new = Strip.glass(height: height, grey: 35 / 255, density: 0.4) { holes.glass(at: $0) }
                let old = OldStrip.machine(holes, height: height)
                #expect(try bytes(new.blur) == bytes(old.blur) && bytes(new.veil) == bytes(old.veil), "\(holes) in \(height)")
            }
        }
    }

    @Test func aDiffsGlassIsTheSame() throws {
        for height in Self.heights {
            for (from, to) in [(0, 0), (-400, 1_300), (100.3, 400.7), (300, 300), (-CGFloat.infinity, .infinity)] as [(CGFloat, CGFloat)] {
                let new = Strip.glass(height: height, grey: Palette.glassGrey, density: 0.5) { y in
                    let soft = max(from - y, y - to).ramp(0, 28)
                    return (soft, soft)
                }
                let old = OldStrip.focus(from: from, to: to, height: height)
                #expect(try bytes(new.blur) == bytes(old.blur) && bytes(new.veil) == bytes(old.veil))
            }
        }
    }

    @Test func aStripIsTheSame() throws {
        for (length, isUpright) in [(128, false), (128, true), (1, true), (3, false)] {
            let value = { (x: CGFloat) in (grey: 0.3 * x * x, alpha: 0.3 + 0.7 * x * x) }
            let new = try #require(Strip.image(length: length, isUpright: isUpright, value))
            let old = try #require(OldStrip.image(length: length, isUpright: isUpright, value))
            #expect(try bytes(new) == bytes(old))
            #expect(new.width == old.width && new.height == old.height && new.bytesPerRow == old.bytesPerRow)
            #expect(new.colorSpace == old.colorSpace && new.bitmapInfo == old.bitmapInfo && new.shouldInterpolate == old.shouldInterpolate)
        }
    }

    /// Prints what a frame of the glass costs. Run it optimised.
    @Test func howLongAFrameTakes() {
        let holes = [GlassHole(from: 163, to: 300, clear: 0.6), GlassHole(from: 348, to: 523, clear: 1, fades: 0.5)]
        func time(_ draw: () -> Void) -> Double {
            let start = ContinuousClock.now
            for _ in 0..<500 { draw() }
            return Double((ContinuousClock.now - start).components.attoseconds) / 1e12 / 500
        }
        let old = time { _ = OldStrip.machine(holes, height: 874) }
        let new = time { _ = Strip.glass(height: 874, grey: 35 / 255, density: 0.4) { holes.glass(at: $0) } }
        print("MEASURED glass, µs a frame: old \(old), new \(new)")
    }
}

/// How the strips were drawn before.
private enum OldStrip {
    static func image(
        length: Int = 128, isUpright: Bool = false, _ value: (_ x: CGFloat) -> (grey: CGFloat, alpha: CGFloat)
    ) -> CGImage? {
        let length = max(2, length), width = isUpright ? 1 : length
        var pixels = [UInt8](repeating: 0, count: length * 4)
        for i in 0..<length {
            let (grey, alpha) = value(CGFloat(i) / CGFloat(length - 1))
            let g = UInt8((grey * 255).rounded())
            pixels.replaceSubrange(i * 4..<i * 4 + 4, with: [g, g, g, UInt8((alpha * 255).rounded())])
        }
        guard let data = CGDataProvider(data: Data(pixels) as CFData) else { return nil }
        return CGImage(
            width: width, height: isUpright ? length : 1, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
            space: CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
            provider: data, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
    }

    static func machine(_ holes: [GlassHole], height: CGFloat) -> (blur: CGImage?, veil: CGImage?) {
        func strip(_ soft: (GlassHole, CGFloat) -> CGFloat, pixel: (CGFloat) -> (grey: CGFloat, alpha: CGFloat)) -> CGImage? {
            image(length: Int(height), isUpright: true) { place in
                let y = place * height
                return pixel(holes.reduce(1) { min($0, 1 - $1.clear * (1 - soft($1, y))) })
            }
        }
        let blur = strip { hole, y in
            let soft = level(max(hole.from - y, y - hole.to), edge)
            guard hole.fades > 0 else { return soft }
            let share = min(1, max(0.1, (hole.to - hole.from) / 312))
            return max(soft, hole.fades * level((hole.from - y) / share, older))
        } pixel: { (0, $0) }
        let veil = strip { hole, y in max(hole.from - y, y - hole.to).ramp(0, 24) } pixel: { soft in
            let cover = 0.4 * soft
            return (35 / 255 * cover, cover)
        }
        return (blur, veil)
    }

    static func focus(from: CGFloat, to: CGFloat, height: CGFloat) -> (blur: CGImage?, veil: CGImage?) {
        let soft = { (y: CGFloat) in max(from - y * height, y * height - to).ramp(0, 28) }
        let blur = image(length: Int(height), isUpright: true) { (0, soft($0)) }
        let veil = image(length: Int(height), isUpright: true) { y in
            let cover = 0.5 * soft(y)
            return (Palette.glassGrey * cover, cover)
        }
        return (blur, veil)
    }

    private static let edge: [(out: CGFloat, soft: CGFloat)] = [(-10, 0), (4, 4 / 18), (12, 8 / 18), (24, 13 / 18), (40, 1)]
    private static let older: [(out: CGFloat, soft: CGFloat)] = [(-150, 0), (-62, 3 / 18), (-26, 9 / 18), (0, 1)]

    private static func level(_ out: CGFloat, _ stops: [(out: CGFloat, soft: CGFloat)]) -> CGFloat {
        guard out > stops[0].out else { return stops[0].soft }
        for (a, b) in zip(stops, stops.dropFirst()) where out < b.out {
            return .mix(a.soft, b.soft, (out - a.out) / (b.out - a.out))
        }
        return stops[stops.count - 1].soft
    }
}
