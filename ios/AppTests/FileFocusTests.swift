import Foundation
import Testing

/// Which files of a diff are in focus as it is scrolled.
struct FileFocusTests {
    private let height: CGFloat = 600

    @Test func theFirstFileIsReadAtTheTopAndTheLastAtTheEnd() throws {
        #expect(FileFocus.reading(at: 0, of: 5000, height: height) == 0)
        #expect(FileFocus.reading(at: 5000, of: 5000, height: height) == height)
        #expect(FileFocus.reading(at: 2500, of: 5000, height: height) == 0.35 * height)
    }

    @Test func aShortDiffIsReadAllAtOnce() {
        #expect(FileFocus.reading(at: 0, of: 200, height: height) == nil)
    }

    /// No file is skipped, and scrolling on never turns back.
    @Test(arguments: [320, 700, 5000] as [CGFloat])
    func readingOnlyGoesOn(most: CGFloat) throws {
        var last: CGFloat = 0
        for offset in stride(from: 0, through: most, by: 4) {
            let place = offset + (try #require(FileFocus.reading(at: offset, of: most, height: height)))
            #expect(place >= last)
            last = place
        }
        #expect(last == most + height)
    }

    @Test func aLongFileIsReadAlone() {
        #expect(FileFocus.files(at: 200, of: [-.infinity, 100, 550, .infinity], height: height) == 1...1)
    }

    @Test func smallFilesAreReadTogether() {
        let tops = stride(from: 0, through: 1000, by: 100).map { CGFloat($0) }
        #expect(FileFocus.files(at: 0, of: tops, height: height) == 0...2)
        #expect(FileFocus.files(at: 210, of: tops, height: height) == 2...4)
        // At the end those before it make up the rest.
        #expect(FileFocus.files(at: 600, of: tops.map { $0 - 400 }, height: height) == 7...9)
    }

    @Test func theFocusGlidesOverToTheNextFile() {
        var focus = FileFocus()
        focus.turn(to: 0, of: [0, 400, 1200], height: height, still: false)
        #expect(focus.isAtRest && focus.from == 0 && focus.to == 400)
        focus.turn(to: 210, of: [-200, 200, 1000], height: height, still: false)
        // It starts where it was and ends at the file's own edges.
        #expect(!focus.isAtRest && focus.from == 0 && focus.to == 400)
        for _ in 0..<240 { focus.step(1 / 120) }
        #expect(focus.isAtRest && focus.from == 200 && focus.to == 660)
    }

    @Test func itIsThereAtOnceWithReduceMotion() {
        var focus = FileFocus()
        focus.turn(to: 0, of: [0, 400, 1200], height: height, still: true)
        focus.turn(to: 210, of: [-200, 200, 1000], height: height, still: true)
        #expect(focus.isAtRest && focus.from == 200)
    }
}
