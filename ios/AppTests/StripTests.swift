import CoreGraphics
import Foundation
import Testing

/// The strips the glass is drawn from, one pixel for each line.
@Suite struct StripTests {
    /// Each line's grey and opacity, 0...255.
    private func pixels(_ image: CGImage?) throws -> [(grey: UInt8, alpha: UInt8)] {
        let image = try #require(image), data = try #require(image.dataProvider?.data) as Data
        return (0..<image.width * image.height).map { (data[$0 * 4], data[$0 * 4 + 3]) }
    }

    @Test func aHoleIsClearAndSoftAtItsEdges() throws {
        let holes = [GlassHole(from: 100, to: 300, clear: 1)]
        let glass = Strip.glass(height: 401, grey: 0.5, density: 0.4) { holes.glass(at: $0) }
        let blur = try pixels(glass.blur).map(\.alpha), veil = try pixels(glass.veil)
        #expect(blur.count == 401 && veil.count == 401)
        #expect(blur[200] == 0 && veil[200].alpha == 0)
        // Whole again 40 points outside it, the veil after 24.
        #expect(blur[60] == 255 && blur[340] == 255 && veil[76].alpha == 102 && veil[76].grey == 51)
        for y in 60..<200 { #expect(blur[y] >= blur[y + 1] && veil[y].alpha >= veil[y + 1].alpha, "\(y)") }
        for y in 0...200 { #expect(blur[y] == blur[400 - y] && veil[y] == veil[400 - y], "\(y)") }
    }

    @Test func whatWasReadAlreadyGoesSoft() throws {
        let hole = GlassHole(from: 0, to: 312, clear: 1, fades: 1)
        #expect([hole].glass(at: 10).blur > 0.5 && [hole].glass(at: 160).blur == 0)
    }

    @Test func aHoleHalfOpenIsHalfClear() {
        #expect([GlassHole(from: 0, to: 100, clear: 0.5)].glass(at: 50) == (0.5, 0.5))
        #expect([GlassHole]().glass(at: 50) == (1, 1))
    }

    @Test func aStripGoesFromOneEndToTheOther() throws {
        let level = try pixels(Strip.image(length: 5) { (0, $0) }).map(\.alpha)
        #expect(level == [0, 64, 128, 191, 255])
    }
}
