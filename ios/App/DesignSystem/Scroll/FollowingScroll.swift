import SwiftUI

/// A scroll view that opens at its end and keeps to it while its content
/// grows, for as long as the reader is there. Scrolling away stops it, so
/// reading back is never pulled forward; reaching the end again, or setting
/// `following`, goes back to the end and resumes. The timeline, a step's
/// words and a task's output all read this way.
///
/// The page stands still for as long as there is room under the end, and
/// then glides on (``Stride``). It never goes back by itself: when its rows
/// grow shorter, the room under them grows.
///
/// Rows that load in above the others leave what is on the page where it
/// is. They wait for the page to be at rest, and land all at once. SwiftUI
/// keeps the place of a lazy stack by itself, but loses it when more than
/// fifteen or so land together, and does not let it be put right while the
/// page moves. On a page that is mostly empty they are what it opens with.
///
/// The content is a lazy stack of the rows it is given, each a
/// ``scrollRow(_:)``, and then a ``ScrollEnd``, the real end: a lazy stack
/// only guesses the height of rows it has not laid out. It is not a
/// `scrollTargetLayout()`: that has SwiftUI keep a row of its choice in
/// place, by moving the page all at once under rows that take their time.
struct FollowingScroll<Row, ID: Hashable & Sendable, Content: View>: View {
    /// How far the page goes when its end reaches the floor.
    enum Stride {
        /// As far as it must: output, which is watched go by.
        case line
        /// A third of a page further. What is read line by line should not
        /// move with every line.
        case page

        func room(on page: CGFloat) -> CGFloat {
            self == .page ? (page / 3).rounded() : 0
        }
    }

    @Binding var following: Bool
    let stride: Stride
    /// What it opens with rises into its place: it is the page, and not a
    /// part of one that moves by itself.
    let rises: Bool
    /// Keeps a row in its place while the ones above it open and close.
    let hold: ScrollHold?
    let rows: [Row]
    let id: KeyPath<Row, ID>
    /// `waits`: more rows have loaded above the ones it is given.
    let content: (_ rows: ArraySlice<Row>, _ waits: Bool) -> Content

    /// The first two rows that have landed. The ones above them wait. Two,
    /// because what loads above can take the first one in: a stretch of
    /// work has one row, however much of it there is.
    @State private var firsts: [ID] = []
    @State private var position = ScrollPosition()
    /// It stands at its end, and may be seen.
    @State private var isOpen = false
    /// The least the content measures: as far down as the page shows. A
    /// scroll view whose content grows shorter than that moves back to its
    /// new end.
    @State private var leastHeight: CGFloat = 0
    @State private var page = Page()
    @State private var glide = Glide()
    @State private var isGliding = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    init(
        following: Binding<Bool>, stride: Stride, rises: Bool = false, hold: ScrollHold? = nil, rows: [Row], id: KeyPath<Row, ID>,
        @ViewBuilder content: @escaping (_ rows: ArraySlice<Row>, _ waits: Bool) -> Content
    ) {
        _following = following
        self.stride = stride
        self.rises = rises
        self.hold = hold
        self.rows = rows
        self.id = id
        self.content = content
    }

    /// Where the rows that have landed begin.
    private var start: Int {
        for (place, first) in firsts.enumerated() {
            if let index = rows.firstIndex(where: { $0[keyPath: id] == first }) { return max(index - place, 0) }
        }
        return 0
    }

    var body: some View {
        let landed = rows[start...]
        let first = landed.first?[keyPath: id]
        ScrollViewReader { scroll in
            ScrollView {
                Landed(rows: landed, content: content)
                    .transaction(value: first) { $0.disablesAnimations = true }
                    .onGeometryChange(for: CGFloat.self, of: \.size.height) { _ in settleSoon(in: scroll) }
                    .frame(minHeight: leastHeight, alignment: .top)
                    .background {
                        GeometryReader { proxy in Color.clear.onAppear { page.content = proxy } }
                    }
                    .environment(\.scrollPage, page)
                    .animation(isOpen ? Motion.rise(reduced: reduceMotion) : nil) {
                        $0.modifier(Lift(y: rises && !isOpen && !reduceMotion ? Motion.riseDistance : 0).ignoredByLayout())
                    }
            }
            .scrollPosition($position)
            .animation(isOpen ? Motion.reveal : nil) { $0.opacity(isOpen ? 1 : 0) }
            .onScrollGeometryChange(for: ScrollGeometry.self, of: \.self) { _, _ in settleSoon(in: scroll) }
            .onScrollPhaseChange { old, new in
                page.phase = new
                if new.isByFinger { stopGliding() }
                // Where the reader leaves the page is where they want it,
                // unless it is on its way: that ends the fling it was in.
                if new == .idle, old.isByFinger, !isGliding { rest() }
                land()
                settleSoon(in: scroll)
            }
            // What the reader opened as they asked the page to stay is laid
            // out with this frame.
            .onChange(of: following) { settleSoon(in: scroll) }
            .onChange(of: rows.prefix(2).map { $0[keyPath: id] }, initial: true) { land() }
            .onChange(of: isGliding) { land() }
            .onChange(of: first, initial: true) { old, _ in
                if !isOpen || old == nil || page.place.isBare { open(in: scroll) } else { hold(landed, in: scroll) }
            }
            .onAppear {
                hold?.attach(page) {
                    stopGliding()
                    leastHeight = Page.tallest
                } scroll: {
                    position.scrollTo(y: $0)
                } end: {
                    page.settled = page.place
                    leastHeight = page.place.top + page.place.floor
                    land()
                    settleSoon(in: scroll)
                }
            }
            .onDisappear { stopGliding() }
        }
    }

    private func land() {
        guard page.phase == .idle, !isGliding, !page.isHeld, page.putting == nil else { return }
        let now = rows.prefix(2).map { $0[keyPath: id] }
        if firsts != now { firsts = now }
    }

    /// Puts the page at its end before it is seen.
    private func open(in scroll: ScrollViewProxy) {
        isOpen = false
        put(ScrollEnd.id, height: 0, at: { page.place.floor }, in: scroll) {
            rest()
            isOpen = true
        }
    }

    /// Rows have come or gone above: what is on the page stays there. The
    /// lowest of it is put back where it was, the end if that is in sight:
    /// what is higher up may have changed with what came.
    private func hold(_ landed: ArraySlice<Row>, in scroll: ScrollViewProxy) {
        guard page.phase == .idle, !isGliding else { return }
        let before = page.place
        func keep(_ row: some Hashable & Sendable) {
            guard let frame = before.rows[row] else { return }
            put(row, height: frame.height, at: { frame.maxY }, in: scroll) {
                // What had settled is as much further down as the page is.
                page.settled?.top += page.place.top - before.top
            }
        }
        if before.shows(ScrollEnd.id) {
            keep(ScrollEnd.id)
        } else if let row = landed.last(where: { before.shows($0[keyPath: id]) }) {
            keep(row[keyPath: id])
        }
    }

    /// Puts the lower edge of a row where it belongs on the page. That takes
    /// a few frames: a lazy stack learns how tall its rows are by laying
    /// them out, and the bars come a frame after the page. It is there once
    /// it has stayed there.
    private func put(
        _ row: some Hashable & Sendable, height: CGFloat, at edge: @escaping () -> CGFloat,
        in scroll: ScrollViewProxy, then: @escaping () -> Void
    ) {
        // On its way the page can go as far down as it must, whatever the
        // stack takes the height of its rows for.
        leastHeight = Page.tallest
        scroll.scrollTo(row, anchor: page.place.point(for: height, at: edge()))
        page.putting?.cancel()
        page.putting = Task {
            var wasThere = false
            for _ in 0..<8 {
                if Task.isCancelled || isGliding || page.phase.isByFinger { break }
                page.look()
                let frame = page.place.rows[row]
                // Or as near as it gets: the content begins on the page.
                let isThere = frame.map { abs($0.maxY - edge()) <= 1 || $0.maxY < edge() && page.place.top <= 0 } ?? false
                if isThere, wasThere { break }
                if !isThere {
                    scroll.scrollTo(row, anchor: page.place.point(for: frame?.height ?? height, at: edge()))
                }
                wasThere = isThere
                try? await Task.sleep(for: .milliseconds(16))
            }
            guard !Task.isCancelled else { return }
            page.putting = nil
            page.look()
            leastHeight = page.place.top + page.place.floor
            then()
            land()
            settle(in: scroll)
        }
    }

    /// Something moved, the end, the bars or the page, or was asked to.
    /// Where everything is is looked up once the frame is done.
    private func settleSoon(in scroll: ScrollViewProxy) {
        guard !page.settlesSoon else { return }
        page.settlesSoon = true
        Task { @MainActor in
            page.settlesSoon = false
            settle(in: scroll)
        }
    }

    private func settle(in scroll: ScrollViewProxy) {
        // What puts the page somewhere, or takes it there, looks for itself.
        guard isOpen, page.putting == nil, !isGliding, !page.isHeld else { return }
        page.look()
        if following, !page.follows {
            // Asked to follow again, from somewhere back. From far back,
            // the last page of the way is enough to see.
            page.follows = true
            let way = min(page.place.past, page.place.floor)
            if !page.place.isAtEnd { return goOn(from: page.place.top + page.place.past - way, room: 0, in: scroll) }
        }
        // The finger moves the page, or it stays where the reader left it,
        // or they had the system move it: a tap on the status bar is no
        // phase of the scroll.
        guard following, !page.phase.isByFinger, page.hasNews else {
            page.follows = page.place.isAtEnd
            // Told to stay, with its end still there: what has grown so far
            // is what the reader opened.
            if page.follows, !following { rest() }
            following = page.follows
            return
        }
        let place = page.place
        if place.past <= 0.5 {
            rest()
        } else if page.barsGrew || place.past > 2 * place.floor {
            // A bar takes the page along as it grows over it. And what lands
            // by the page (a thread that was away) is not watched.
            scroll.scrollTo(ScrollEnd.id, anchor: .bottom)
        } else {
            goOn(from: place.top, room: stride.room(on: place.floor), in: scroll)
        }
    }

    /// The page is where it should be, and stays there whatever its rows do.
    private func rest() {
        guard page.phase == .idle else { return }
        page.look()
        page.settled = page.place
        leastHeight = page.place.top + page.place.floor
    }

    private func goOn(from start: CGFloat, room: CGFloat, in scroll: ScrollViewProxy) {
        isGliding = true
        glide.start(page: page, from: start, room: room, atOnce: reduceMotion) { top, goal in
            leastHeight = goal + page.place.floor
            position.scrollTo(y: top)
        } arrived: {
            isGliding = false
            if page.place.isAtEnd { rest() } else { scroll.scrollTo(ScrollEnd.id, anchor: .bottom) }
        }
    }

    private func stopGliding() {
        glide.stop()
        isGliding = false
    }
}

/// The rows on the page and around it. A view of its own: nothing in it
/// changes while the page is on its way.
private struct Landed<Row, Content: View>: View {
    let rows: ArraySlice<Row>
    let content: (_ rows: ArraySlice<Row>, _ waits: Bool) -> Content

    var body: some View { content(rows, rows.startIndex > 0) }
}

/// Draws the content off its place.
private struct Lift: GeometryEffect {
    var y: CGFloat

    var animatableData: CGFloat {
        get { y }
        set { y = newValue }
    }

    func effectValue(size: CGSize) -> ProjectionTransform {
        ProjectionTransform(CGAffineTransform(translationX: 0, y: y))
    }
}

private extension ScrollPhase {
    var isByFinger: Bool { self == .tracking || self == .interacting || self == .decelerating }
}

/// What a ``FollowingScroll`` knows of its page. Not the view's state: it
/// changes with every frame of a scroll, and nothing is drawn from it.
@MainActor
private final class Page {
    struct Place {
        /// How far into the content the page's upper edge is.
        var top: CGFloat = 0
        /// The page's height: what shows between the bars.
        var floor: CGFloat = 0
        /// Where the rows that are laid out stand, the end among them, from
        /// the page's upper edge.
        var rows: [AnyHashable: CGRect] = [:]
        /// How far down the content ends: a guess while the end is not laid
        /// out.
        var end: CGFloat = 0

        /// How far the end is past the floor; less than nothing while there
        /// is room under it.
        var past: CGFloat { end - floor }
        var isAtEnd: Bool { past <= ScrollEnd.reach }
        /// All there is stands on the page, and leaves most of it empty.
        var isBare: Bool { top <= 0 && end < floor / 2 }

        func shows(_ row: some Hashable) -> Bool {
            rows[row].map { $0.maxY > 0 && $0.minY < floor } ?? false
        }

        /// Where `scrollTo` is to put a row for its lower edge to be at
        /// `edge`: the point of the page that is as far down it as the same
        /// point of the row.
        func point(for height: CGFloat, at edge: CGFloat) -> UnitPoint {
            let rest = floor - height
            return UnitPoint(x: 0.5, y: rest == 0 ? 1 : (edge - height) / rest)
        }
    }

    /// More than any content is tall.
    static let tallest: CGFloat = 1_000_000

    /// The content and the rows that are laid out, to be asked where they
    /// are.
    var content: GeometryProxy?
    var rows: [AnyHashable: GeometryProxy] = [:]
    private(set) var place = Place()
    /// Where the page last came to rest.
    var settled: Place?
    var phase: ScrollPhase = .idle
    /// Whether it followed when it last settled. `following` can have been
    /// set since: that is a request, and stands until it is seen to.
    var follows = true
    var settlesSoon = false
    /// A ``ScrollHold`` has it.
    var isHeld = false
    /// A row is being put where it belongs.
    var putting: Task<Void, Never>?

    /// Looks up where everything is. SwiftUI tells when something moves,
    /// but of each thing only twice a frame, and rows that land take more
    /// than that to find their places: what it told last may never have
    /// shown.
    func look() {
        guard let content else { return }
        let all = content.frame(in: .scrollView)
        let rows = rows.mapValues { $0.frame(in: .scrollView) }
        place = Place(
            top: -all.minY, floor: (content.bounds(of: .scrollView)?.height ?? 0).rounded(),
            rows: rows, end: rows[ScrollEnd.id]?.maxY ?? all.maxY)
    }

    /// Where its upper edge is on the screen.
    var screenTop: CGFloat {
        guard let content else { return 0 }
        return content.frame(in: .global).minY - content.frame(in: .scrollView).minY
    }

    /// A bar over the page has changed its height, and grew.
    private var barsMoved: Bool { place.floor != settled?.floor }
    var barsGrew: Bool { settled.map { place.floor < $0.floor } ?? true }

    /// Only what has changed since it settled is a reason to move the page:
    /// the bars, or where its content ends. When neither has, and it is not
    /// where it was, the reader moved it. So they did when it went up until
    /// its end was out of sight: it never does that by itself, and where
    /// the end is then is only a guess.
    var hasNews: Bool {
        guard let settled else { return true }
        if !place.shows(ScrollEnd.id), place.top < settled.top - 1 { return false }
        return barsMoved || abs((place.top + place.end) - (settled.top + settled.end)) > 1
    }
}

/// The page on its way, on a spring without overshoot.
///
/// SwiftUI's animated scroll puts the page at its goal at once and only
/// draws the way there. A lazy stack goes by where the page is, so it drops
/// the rows that will be out of sight while they still show, and the top of
/// the screen is blank for as long as the scroll takes. Here the page is
/// where it is drawn. More that lands on the way moves the goal and not the
/// speed.
@MainActor
private final class Glide {
    private var page: Page?
    private var room: CGFloat = 0
    private var move: (_ top: CGFloat, _ goal: CGFloat) -> Void = { _, _ in }
    private var arrived: () -> Void = {}

    private var link: CADisplayLink?
    private var lastFrame: CFTimeInterval = 0
    /// Where the page goes, and where it was last asked to be: finer than
    /// where it is, which is on a whole pixel.
    private var goal: CGFloat = 0 {
        didSet { if abs(goal - oldValue) > 0.5 { latest = lastFrame + Self.longest } }
    }
    private var asked: CGFloat = 0
    /// Points a second.
    private var speed: CGFloat = 0
    /// When it is over, there or not: a page can go no further than its
    /// content.
    private var latest: CFTimeInterval = 0
    private static let longest: CFTimeInterval = 3 * Motion.glideResponse

    func start(
        page: Page, from start: CGFloat, room: CGFloat, atOnce: Bool,
        move: @escaping (_ top: CGFloat, _ goal: CGFloat) -> Void, arrived: @escaping () -> Void
    ) {
        stop()
        self.page = page
        self.room = room
        self.move = move
        self.arrived = arrived
        lastFrame = CACurrentMediaTime()
        latest = lastFrame + Self.longest
        goal = (page.place.top + page.place.past).rounded(.up) + room
        asked = atOnce ? goal : start
        speed = 0
        let link = CADisplayLink(target: self, selector: #selector(tick(_:)))
        link.preferredFrameRateRange = .full
        link.add(to: .main, forMode: .common)
        self.link = link
        move(asked, goal)
    }

    func stop() {
        link?.invalidate()
        link = nil
        page = nil
        move = { _, _ in }
        arrived = {}
    }

    @objc private func tick(_ link: CADisplayLink) {
        guard let page else { return stop() }
        page.look()
        let seconds = min(max(link.targetTimestamp - lastFrame, 0), 1 / 30)
        lastFrame = link.targetTimestamp

        // Rows above were laid out and took the page with them.
        let drift = page.place.top - asked
        if abs(drift) > 1 {
            asked += drift
            goal += drift
        }
        let end = page.place.top + page.place.past
        if end > goal + 0.5 || room == 0 { goal = end + room }

        let left = goal - asked
        guard lastFrame < latest, abs(left) > 0.5 || abs(speed) > 20 else {
            let arrived = arrived
            stop()
            return arrived()
        }
        var pace = 2 * CGFloat.pi / Motion.glideResponse
        // The end can turn out to be nearer than guessed: slow down in
        // time, and not past it.
        if left > 0 { pace = max(pace, speed / left) }
        let pull = speed - pace * left
        let decay = exp(-pace * seconds)
        let leftAfter = (left - pull * seconds) * decay
        speed = (speed - pace * pull * seconds) * decay
        asked += left - leftAfter
        move(asked, goal)
    }
}

/// Keeps a row of a ``FollowingScroll`` where it is on the page while the
/// rows above it open and close, a frame at a time. Whoever changes them
/// says how much taller they get: putting the page right a frame later
/// would show.
@MainActor
final class ScrollHold {
    private var page: Page?
    private var begin: () -> Void = {}
    private var scroll: (_ top: CGFloat) -> Void = { _ in }
    private var end: () -> Void = {}
    private var row: AnyHashable?
    private var y: CGFloat = 0
    /// The way of the row to another place on the page.
    private var way: Damped?
    private var walk: Frames?

    fileprivate func attach(
        _ page: Page, begin: @escaping () -> Void, scroll: @escaping (_ top: CGFloat) -> Void, end: @escaping () -> Void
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
        walk = Frames { [self] _ in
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

    private func take(_ page: Page) {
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
        return page?.place.rows.filter { $0.value.minY < page?.place.floor ?? 0 }.max { $0.value.maxY < $1.value.maxY }?.key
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

/// The end of the content of a ``FollowingScroll``: the last view in its
/// stack, as tall as the space wanted below the last row.
struct ScrollEnd: View {
    static let id = "scroll-end"
    /// How near the end counts as being there.
    static let reach: CGFloat = 40

    var height: CGFloat = 1

    var body: some View {
        Color.clear
            .frame(height: max(height, 1))
            .accessibilityHidden(true)
            .scrollRow(Self.id)
            .id(Self.id)
    }
}

extension View {
    /// A row of a ``FollowingScroll``, which knows where it stands while it
    /// is on the page.
    func scrollRow(_ id: some Hashable & Sendable) -> some View {
        modifier(ScrollRow(id: AnyHashable(id)))
    }
}

private struct ScrollRow: ViewModifier {
    let id: AnyHashable
    @Environment(\.scrollPage) private var page

    func body(content: Content) -> some View {
        content.background {
            GeometryReader { proxy in
                Color.clear
                    .onAppear { page?.rows[id] = proxy }
                    .onDisappear { page?.rows[id] = nil }
            }
        }
    }
}

private extension EnvironmentValues {
    @Entry var scrollPage: Page?
}
