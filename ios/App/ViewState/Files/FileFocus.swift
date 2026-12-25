import Foundation

/// What of a diff is being read: the file in focus, and small ones after it
/// up to half a page. Those above and below are soft.
///
/// Its edges are the files' own. As the next one is turned to they glide on
/// from where they were, so the focus passes over from file to file.
nonisolated struct FileFocus: Equatable {
    private var files: ClosedRange<Int>?
    private var above: CGFloat = 0, below: CGFloat = 0
    /// How far the focus still is from the file's edges.
    private var top = Damped(0, pace: 10), bottom = Damped(0, pace: 10)

    var from: CGFloat { above + top.value }
    var to: CGFloat { below + bottom.value }
    var isAtRest: Bool { top.isAtRest && bottom.isAtRest }

    /// Turns to the file that is read at `line` on a page `height` tall.
    /// `tops`: where each file starts on it, and where the last one ends.
    /// How far they go on out of sight makes no difference.
    mutating func turn(to line: CGFloat, of tops: [CGFloat], height: CGFloat, still: Bool) {
        let (from, to) = (from, to), out: CGFloat = 60
        let files = Self.files(at: line, of: tops, height: height)
        (above, below) = (max(tops[files.lowerBound], -out), min(tops[files.upperBound + 1], height + out))
        guard files != self.files else { return }
        if self.files != nil, !still {
            self.top = Damped(from - above, pace: 10)
            self.bottom = Damped(to - below, pace: 10)
        }
        self.files = files
    }

    mutating func step(_ seconds: CGFloat) {
        top.step(seconds)
        bottom.step(seconds)
    }

    /// The file at `line`, with those after it, or at the end before it,
    /// until they fill half the page.
    static func files(at line: CGFloat, of tops: [CGFloat], height: CGFloat) -> ClosedRange<Int> {
        let most = tops.count - 2
        var first = min(most, tops.lastIndex { $0 <= line } ?? 0), last = first
        var room: CGFloat { min(tops[last + 1], height) - max(tops[first], 0) }
        while room < height / 2, last < most, tops[last + 1] < height { last += 1 }
        while room < height / 2, first > 0, tops[first] > 0 { first -= 1 }
        return first...last
    }

    /// Where on the page is being read: a third down, but at its first line
    /// before it is scrolled and at its last once it is at its end, or the
    /// files there could never be turned to. Nil where there is little to
    /// scroll: all of it is read at once.
    static func reading(at offset: CGFloat, of most: CGFloat, height: CGFloat) -> CGFloat? {
        guard height > 0, most > height / 2 else { return nil }
        let way = min(height, most / 2)
        let begun = min(1, max(0, offset / way)), left = min(1, max(0, (most - offset) / way))
        return height * (0.35 * begun + 0.65 * (1 - left))
    }
}
