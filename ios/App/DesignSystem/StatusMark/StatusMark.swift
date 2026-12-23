import SwiftUI
import UIKit

/// What an agent is doing, as one line and two dots (`StatusMarkState`).
/// The line bends from one status into the next. The words beside it carry
/// the meaning, so it is hidden from VoiceOver.
///
/// Core Animation plays it by itself (`LineFilm`), so it costs the app
/// nothing per frame. What is over, or at rest, is one still path. With
/// Reduce Motion on, every status is.
struct StatusMark: UIViewRepresentable {
    var state: StatusMarkState
    var size = LineSize.row
    /// How wide it stands, for one that grows (`LineSize.panel`).
    var width: CGFloat?
    var helpers = 0
    /// Whose status it is. The line never bends from one thread's into
    /// another's.
    var owner = ""

    func makeUIView(context: Context) -> StatusMarkView { StatusMarkView(size: size) }

    func updateUIView(_ view: StatusMarkView, context: Context) {
        view.show(state, helpers: helpers, owner: owner)
        if let width { view.width = width }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: StatusMarkView, context: Context) -> CGSize? {
        width.map { CGSize(width: $0, height: $0 * size.box.height / size.box.width) } ?? size.box
    }
}

final class StatusMarkView: UIView {
    let size: LineSize
    private(set) var state: StatusMarkState?
    private var helpers = 0
    private var owner = ""
    /// The mark is in a view that is hidden for now: nothing of it moves,
    /// and it is where it would have been once it is back.
    var isPaused = false {
        didSet { if isPaused != oldValue { play() } }
    }

    /// The film stays the same and is drawn smaller, with a line as thick as
    /// that size has it: the dots are as wide as the thinnest needs them,
    /// and a rim makes up the rest.
    var width: CGFloat {
        didSet {
            guard width != oldValue else { return }
            let scale = width / size.box.width, stroke = LineSize.stroke(at: width) / scale
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            for part in [line, dots] { part.setAffineTransform(CGAffineTransform(scaleX: scale, y: scale)) }
            line.lineWidth = stroke
            dots.lineWidth = LineSize.dot * (stroke - size.stroke)
            CATransaction.commit()
        }
    }

    /// When the first drawing of the status is due, and what the line goes
    /// home from until then.
    private var start: CFTimeInterval = 0
    private var last: LineDrawing?

    private let line = CAShapeLayer(), dots = CAShapeLayer()

    init(size: LineSize) {
        self.size = size
        width = size.box.width
        super.init(frame: CGRect(origin: .zero, size: size.box))
        isUserInteractionEnabled = false
        accessibilityElementsHidden = true
        // What flies off is gone at the edge.
        clipsToBounds = true
        line.fillColor = nil
        line.lineWidth = size.stroke
        line.lineCap = .round
        line.lineJoin = .round
        dots.fillColor = UIColor(Palette.text).cgColor
        dots.strokeColor = dots.fillColor
        dots.lineWidth = 0
        for part in [line, dots] {
            part.contentsScale = UITraitCollection.current.displayScale
            layer.addSublayer(part)
        }
        NotificationCenter.default.addObserver(
            self, selector: #selector(play), name: UIAccessibility.reduceMotionStatusDidChangeNotification, object: nil)
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override var intrinsicContentSize: CGSize { size.box }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        play()
    }

    func show(_ next: StatusMarkState, helpers: Int = 0, owner: String = "") {
        guard next != state || helpers != self.helpers || owner != self.owner else { return }
        let now = CACurrentMediaTime()
        let isSeen = canMove && state != nil && owner == self.owner
        if next != state || owner != self.owner {
            last = isSeen ? drawing(at: now) : nil
            // How something ended while nobody could see it is not told again.
            start = isSeen ? now + LineFilm.home : next.act.isEnd ? -.infinity : now
        }
        state = next
        self.helpers = helpers
        self.owner = owner
        play()
    }

    private var canMove: Bool { window != nil && !isPaused && !UIAccessibility.isReduceMotionEnabled }

    /// The drawing that is up now.
    private func drawing(at now: CFTimeInterval) -> LineDrawing? {
        guard let state else { return nil }
        let n = (now - start) * LineFilm.rate
        if n < 0, let last { return last.home(to: state.act.drawing(0), after: n + LineFilm.home * LineFilm.rate) }
        return state.isStill ? state.act.drawing(state.act.still) : state.act.drawing(n.rounded(.down), helpers: helpers)
    }

    /// Puts up the still drawing, and over it what is left of the film.
    @objc private func play() {
        guard let state else { return }
        let now = CACurrentMediaTime(), act = state.act
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        for part in [line, dots] { part.removeAllAnimations() }
        let still = act.drawing(act.isEnd ? act.length : act.still, helpers: helpers)
        line.strokeColor = UIColor(state.color).cgColor
        line.path = size.line(still)
        dots.path = size.dots(still)
        if canMove {
            let isOver = state.isStill || (act.isEnd && now > start + act.length / LineFilm.rate)
            if !isOver { add(.act(state, helpers: helpers, size: size), as: "act", at: start, forever: !act.isEnd) }
            if now < start, let last { add(LineFilm(from: last, to: act.drawing(0), size: size), as: "home", at: start - LineFilm.home) }
        }
        CATransaction.commit()
    }

    private func add(_ film: LineFilm, as key: String, at start: CFTimeInterval, forever: Bool = false) {
        for (part, paths) in [(line, film.lines), (dots, film.dots)] {
            let animation = CAKeyframeAnimation(keyPath: "path")
            animation.values = paths
            animation.keyTimes = film.times
            animation.calculationMode = .discrete
            animation.duration = film.duration
            animation.beginTime = start
            animation.preferredFrameRateRange = .exactly(Float(2 * LineFilm.rate))
            part.add(forever ? LoopView.forever(animation) : animation, forKey: key)
        }
    }
}

/// The drawings of an act, or of the way home before it, as paths: twelve a
/// second, twenty-four while the line bends.
nonisolated struct LineFilm: @unchecked Sendable {
    static let rate = 12.0
    /// How long the way home takes.
    static let home = 5 / rate

    private(set) var lines: [CGPath] = [], dots: [CGPath] = []
    /// When each is due, 0...1, and at the end 1.
    private(set) var times: [NSNumber] = []
    let duration: CFTimeInterval

    private init(length: Double, size: LineSize, at moments: [Double], _ drawing: (Double) -> LineDrawing) {
        duration = length / Self.rate
        var last: LineDrawing?
        for n in moments {
            let next = drawing(n)
            guard next != last else { continue }
            lines.append(size.line(next))
            dots.append(size.dots(next, after: last))
            times.append(NSNumber(value: n / length))
            last = next
        }
        times.append(1)
    }

    init(from last: LineDrawing, to first: LineDrawing, size: LineSize) {
        self.init(length: 5, size: size, at: Array(stride(from: 0, to: 5, by: 0.5))) { last.home(to: first, after: $0) }
    }

    /// An act is the same for every mark that shows it, so it is worked out
    /// once.
    @MainActor static func act(_ state: StatusMarkState, helpers: Int, size: LineSize) -> LineFilm {
        let key = Key(state: state, helpers: state == .help ? min(2, helpers) : 0, size: size)
        if let film = acts[key] { return film }
        let act = state.act
        let moments = (0..<Int(act.length)).flatMap { act.isBending(Double($0)) ? [Double($0), Double($0) + 0.5] : [Double($0)] }
        let film = LineFilm(length: act.length, size: size, at: moments) { act.drawing($0, helpers: helpers) }
        acts[key] = film
        return film
    }

    private struct Key: Hashable { var state: StatusMarkState, helpers: Int, size: LineSize }
    @MainActor private static var acts: [Key: LineFilm] = [:]
}
