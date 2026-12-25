import SwiftUI

/// Keeps a row of a ``FollowingScroll`` where it is on the page while the
/// rows above it open and close, a frame at a time. Whoever changes them
/// says how much taller they get: putting the page right a frame later
/// would show.
@MainActor
final class ScrollHold {
    private var page: ScrollPage?
    private var begin: () -> Void = {}
    private var scroll: (_ top: CGFloat) -> Void = { _ in }
    private var end: () -> Void = {}
    private var row: AnyHashable?
    private var y: CGFloat = 0
    /// The way of the row to another place on the page.
    private var way: Damped?
    private var walk: Frames?

    func attach(
        _ page: ScrollPage, begin: @escaping () -> Void, scroll: @escaping (_ top: CGFloat) -> Void,
        end: @escaping () -> Void
    ) {
        self.page = page
        self.begin = begin
        self.scroll = scroll
        self.end = end
    }

    /// Goes to where a row is laid out, half a page with each frame: the
    /// reader sees which way it lies, through the mist.
    func reach(_ row: String, among rows: [String], then: @escaping () -> Void) {
        guard let page else { return }
        take(page)
        guard page.place.rows[row] == nil else { return then() }
        let first = rows.firstIndex { page.place.rows[$0] != nil } ?? 0
        let isAbove = (rows.firstIndex(of: row) ?? 0) < first
        // It holds the walk, which holds this, and whoever asks holds it: a
        // page left on the way must not be kept walking by its own frames.
        walk = Frames { [weak self] _ in
            guard let self else { return }
            page.look()
            if page.phase.isByFinger { return letGo() }
            guard page.place.rows[row] == nil, isAbove ? page.place.top > 0 : page.place.past > 0 else {
                stopWalking()
                return then()
            }
            scroll(max(0, page.place.top + (isAbove ? -0.5 : 0.5) * page.place.floor))
        }
    }

    private func stopWalking() {
        walk?.stop()
        walk = nil
    }

    private func take(_ page: ScrollPage) {
        stopWalking()
        page.look()
        if !page.isHeld { begin() }
        page.isHeld = true
        way = nil
    }

    /// Takes the row it keeps, `height` tall once it is there, as far as it
    /// must go to stand on the page, `margin` under its top.
    func show(height: CGFloat, margin: CGFloat, still: Bool) {
        guard let page, row != nil else { return }
        let goal = max(margin, min(y, page.place.floor - margin - height))
        way = Damped(still ? goal : y, goal: goal, pace: 10)
    }

    /// True once the row is where it goes.
    func step(_ seconds: CGFloat) -> Bool {
        guard var way else { return true }
        way.step(seconds)
        y = way.value
        self.way = way.isAtRest ? nil : way
        return way.isAtRest
    }

    /// The row that is lowest on the page, or its end.
    var last: AnyHashable? {
        page?.look()
        return page?.place.rows.filter { $0.value.minY < page?.place.floor ?? 0 }.max { $0.value.maxY < $1.value.maxY }?
            .key
    }

    func keep(_ row: some Hashable) {
        guard let page else { return }
        take(page)
        // One that is not on the page has nothing to keep.
        self.row = page.place.rows[row].map { _ in AnyHashable(row) }
        y = page.place.rows[row]?.minY ?? 0
    }

    /// Keeps the nearest to a point of the screen.
    func keep(near screenY: CGFloat, among rows: some Sequence<String>) {
        guard let page else { return }
        page.look()
        let y = screenY - page.screenTop
        let near = rows.compactMap { row in page.place.rows[row].map { (row, abs($0.midY - y)) } }.min { $0.1 < $1.1 }
        keep(near?.0 ?? "")
    }

    /// The row goes with the fingers.
    func move(by distance: CGFloat) { y += distance }

    /// The rows above it that are laid out, and where.
    var above: [AnyHashable: CGRect] {
        guard let page else { return [:] }
        page.look()
        guard let row, let top = page.place.rows[row]?.minY else { return [:] }
        return page.place.rows.filter { $0.key != row && $0.value.minY <= top }
    }

    /// `height`: how tall one of the rows above is with the next frame, from
    /// how tall it is now.
    func follow(_ height: (_ row: AnyHashable, _ now: CGFloat) -> CGFloat) {
        let gained = above.reduce(0) { $0 + height($1.key, $1.value.height) - $1.value.height }
        guard let page, let row, let now = page.place.rows[row]?.minY else { return }
        var off = now - y + gained
        // Taken somewhere, the page still ends at its end.
        if way != nil { off = min(off, max(0, page.place.past + gained)) }
        if abs(off) > 0.01 { scroll(max(0, page.place.top + off)) }
    }

    func letGo() {
        guard let page, page.isHeld else { return }
        stopWalking()
        page.look()
        page.isHeld = false
        row = nil
        end()
    }
}
