import SwiftUI

/// What a thread's page is at: whether it follows its end, how far its rows
/// are open, and whether the question on it can be answered. The timeline
/// and the composer both go by it.
@MainActor
@Observable
final class ThreadPage {
    let folding = Folding()
    /// It keeps to its end while the thread grows.
    var follows = true
    /// The user is writing a message: the composer is open on the keyboard.
    var writing = false {
        didSet { if writing { isTold = false } }
    }
    /// Two fingers are on it.
    fileprivate(set) var isPinched = false
    /// The header has grown into its panel, over the page.
    var isTold = false {
        didSet { if isTold { writing = false } }
    }

    /// The message a finger rests on, over the soft page.
    var held: HeldMessage?

    // MARK: The question

    /// The one that waits for the user.
    var asked: String? {
        didSet {
            guard asked != oldValue else { return }
            view = QuestionView()
            look()
        }
    }
    private var view = QuestionView()
    /// Where the last question laid out stands. It can be on the page
    /// before it is known to be the one that waits, and then stand still.
    @ObservationIgnored private var place: (id: String, top: CGFloat, bottom: CGFloat, height: CGFloat)?

    /// The question is on the page, and all of it has been.
    var isAsking: Bool {
        asked != nil && view.isOnPage && view.isRead && !writing && !isTold && (only == nil || only?.sort == .asked)
    }
    /// It has had a moment to come into focus.
    private var hasCome = false
    /// Deny and Approve stand where the composer was.
    var canAnswer: Bool { isAsking && hasCome }

    /// The question comes first, then its answers. Until then Stop is there
    /// and stops.
    func waitForQuestion() async {
        hasCome = false
        guard isAsking else { return }
        try? await Task.sleep(for: .milliseconds(200))
        hasCome = !Task.isCancelled
    }
    /// The rest is soft while the question is what the page is at. A reader
    /// who scrolls back turns to what is there.
    var isHushed: Bool { canAnswer && follows }

    /// Where the question stands on the page, which is `height` tall.
    func questionStands(_ id: String, at top: CGFloat, to bottom: CGFloat, height: CGFloat) {
        place = (id, top, bottom, height)
        look()
    }

    private func look() {
        guard let place, place.id == asked else { return }
        var next = view
        next.stands(at: place.top, to: place.bottom, height: place.height)
        if next != view { view = next }
    }

    // MARK: One sort of work

    /// All that is in focus, of the last run: its rows, first to last.
    struct Only: Equatable {
        let sort: WorkSort
        let rows: [String]
    }
    private(set) var only: Only?

    func isOff(_ row: String) -> Bool { only.map { !$0.rows.contains(row) } ?? false }

    /// Keeps one sort of the last run's work in focus, open to its steps,
    /// and goes to the first of it.
    func keepOnly(_ sort: WorkSort, still: Bool) {
        guard let next = only(sort), let first = next.rows.first else { return }
        only = next
        follows = false
        hold.reach(first, among: rows.map(\.id)) { [self] in
            hold.keep(first)
            hold.show(
                height: Part.Kind.allCases.reduce(0) { $0 + (heights[Part(row: first, kind: $1)] ?? 0) },
                margin: Self.margin, still: still)
            folding.go(to: 1, keeping: stretches(of: next), still: still)
        }
    }

    /// Everything is in focus again.
    func showAll(still: Bool) {
        guard let first = only?.rows.first else { return }
        only = nil
        hold.keep(hold.last.flatMap { $0 as? String } ?? first)
        folding.go(to: 1, still: still)
    }

    func goToEnd(still: Bool) {
        showAll(still: still)
        follows = true
    }

    /// Takes the thread to one of its three lengths.
    func show(_ length: Int, still: Bool) {
        only = nil
        hold.keep(hold.last.flatMap { $0 as? String } ?? "")
        folding.go(to: length, still: still)
    }

    private static let margin: CGFloat = 18

    private func only(_ sort: WorkSort) -> Only? {
        let rows = ThreadRun(lastOf: entries, hasOlder: false).rows(holding: sort, words: reader.words(of:)).map(\.id)
        return rows.isEmpty ? nil : Only(sort: sort, rows: rows)
    }

    /// One that is a single step has nothing more to say open.
    private func stretches(of only: Only) -> Set<Folding.Thing> {
        Set(only.rows.compactMap { id in
            guard case .entry(.work(let work))? = byID[id]?.content, WorkStory(work).only == nil else { return nil }
            return .stretch(work.id)
        })
    }

    /// What is new belongs to it too, and a new run ends it.
    private func lookAgain() {
        guard let only else { return }
        let next = self.only(only.sort)
        guard next != only else { return }
        guard let next, next.rows.first == only.rows.first else { return showAll(still: true) }
        self.only = next
        hold.keep(hold.last.flatMap { $0 as? String } ?? "")
        folding.go(to: 1, keeping: stretches(of: next))
    }

    // MARK: Its rows

    /// Has read the steps of the runs that were looked at up here.
    @ObservationIgnored let reader = WorkReader()
    /// What the rows are made of.
    @ObservationIgnored var entries: [TimelineEntry] = [] {
        didSet { lookAgain() }
    }
    @ObservationIgnored let hold = ScrollHold()
    @ObservationIgnored var rows: [TimelineRowState] = [] {
        didSet { byID = Dictionary(rows.map { ($0.id, $0) }, uniquingKeysWith: { $1 }) }
    }
    @ObservationIgnored private var byID: [String: TimelineRowState] = [:]
    /// How tall each part of a row is when it is open.
    @ObservationIgnored var heights: [Part: CGFloat] = [:]
    @ObservationIgnored private var fingers: CGFloat?

    init() { folding.page = self }

    struct Part: Hashable {
        enum Kind: CaseIterable { case summary, story, steps }
        let row: String
        let kind: Kind
    }

    struct Look: Equatable {
        var share: CGFloat = 1
        var sharpness: CGFloat = 1
        var gap: CGFloat = 0
    }

    /// How much of a part of a row shows; nil when the row has no such part.
    /// The run's sentence is gone before the first words of its story come:
    /// the two say the same thing.
    func look(_ kind: Part.Kind, of row: TimelineRowState) -> Look? {
        let open = row.run.map { folding.share(.run($0)) } ?? 1
        var look = Look()
        if row.folds { look = Look(share: smooth(0.2, 1, open), sharpness: smooth(0.26, 0.5, open)) }
        switch kind {
        case .summary:
            guard row.summary != nil else { return nil }
            look = Look(share: 1 - look.share, sharpness: 1 - smooth(0, 0.24, open))
            look.gap = row.foldedGap * look.share
        case .story:
            look.gap = row.folds ? row.gap * look.share : row.foldedGap + (row.gap - row.foldedGap) * smooth(0.2, 1, open)
        case .steps:
            guard case .entry(.work(let work)) = row.content else { return nil }
            if !work.isLive { look.share *= folding.share(.stretch(work.id)) }
        }
        return look
    }
}

extension ThreadPage: FoldingPage {
    var isMade: Bool {
        hold.above.keys.allSatisfy { id in
            guard let id = id as? String, let row = byID[id] else { return true }
            return Part.Kind.allCases.allSatisfy { look($0, of: row) == nil || heights[Part(row: id, kind: $0)] != nil }
        }
    }

    func keep(_ row: String) { hold.keep(row) }

    func keep(near y: CGFloat) {
        fingers = y
        isPinched = true
        only = nil
        hold.keep(near: y, among: rows.lazy.filter { !$0.folds }.map(\.id))
    }

    func move(to y: CGFloat) {
        if let fingers { hold.move(by: y - fingers) }
        fingers = y
    }

    func step(_ seconds: CGFloat) -> Bool { hold.step(seconds) }

    /// What the rows gain is told from how tall they stand on the page: a
    /// change can come before the one before it is laid out.
    func follow(_ change: () -> Void) {
        change()
        hold.follow { [self] id, height in
            guard let id = id as? String, let row = byID[id] else { return height }
            return Part.Kind.allCases.reduce(0) { sum, kind in
                guard let look = look(kind, of: row) else { return sum }
                return sum + look.gap + (heights[Part(row: id, kind: kind)] ?? 0) * look.share
            }
        }
    }

    func letGo() {
        fingers = nil
        isPinched = false
        hold.letGo()
    }
}

/// How far `x` is from `start` to `end`, eased at both.
nonisolated func smooth(_ start: CGFloat, _ end: CGFloat, _ x: CGFloat) -> CGFloat {
    let t = min(1, max(0, (x - start) / (end - start)))
    return t * t * (3 - 2 * t)
}

/// Two fingers that fold the page and unfold it.
struct PagePinch: UIGestureRecognizerRepresentable {
    let page: ThreadPage
    /// Nothing moves with the fingers: the page is at its new length once
    /// they are up.
    let still: Bool

    func makeUIGestureRecognizer(context: Context) -> Recognizer { Recognizer() }

    func handleUIGestureRecognizerAction(_ pinch: Recognizer, context: Context) {
        let folding = page.folding
        let y = context.converter.location(in: .global).y
        switch pinch.state {
        case .began: folding.pinchBegan(at: y)
        case .changed: if !still { folding.pinched(to: pinch.scale, y: pinch.numberOfTouches < 2 ? nil : y) }
        case .ended:
            if still { folding.pinched(to: pinch.scale, y: nil) }
            folding.pinchEnded(speed: 1.6 * pinch.velocity / max(pinch.scale, 0.1), still: still)
        case .cancelled: folding.pinchEnded(speed: 0, still: still)
        default: break
        }
    }

    /// Tells of the second finger before it has moved: the rows are made
    /// then, and not on the way.
    final class Recognizer: UIPinchGestureRecognizer {
        var touched: (_ isOn: Bool) -> Void = { _ in }

        override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
            super.touchesBegan(touches, with: event)
            if numberOfTouches == 2 { touched(true) }
        }

        override func reset() {
            super.reset()
            touched(false)
        }
    }

    func updateUIGestureRecognizer(_ pinch: Recognizer, context: Context) {
        let folding = page.folding
        pinch.touched = { $0 ? folding.getReady() : folding.pinchFailed() }
    }
}
