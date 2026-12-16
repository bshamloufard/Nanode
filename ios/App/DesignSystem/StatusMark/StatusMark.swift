import Metal
import QuartzCore
import SwiftUI
import UIKit
import os

/// The status mark: three shaded blocks that say what an agent is doing,
/// each state morphing out of the one before (`StatusMarkState`).
///
/// `size` is the mark's slot, in points; its drawing reaches past the slot
/// (the timer and the signs are taller than the cube), so give it room. The
/// words beside it carry the meaning, so it is hidden from VoiceOver.
///
/// Working plays the loop of whoever's work the mark shows: set it once
/// for a screen or a row with `markOwner(_:)`, and every mark inside agrees.
///
/// What it costs: a mark that holds still is an image, drawn once and
/// shared by every mark showing the same frame; it does no work per frame.
/// A mark that moves is drawn by one display link shared by every moving
/// mark, at up to 60 frames a second (30 in Low Power Mode), and only while
/// it is in a window, on screen and in the active scene. With Reduce Motion
/// on, every state shows its still frame.
struct StatusMark: UIViewRepresentable {
    var state: StatusMarkState
    var size: CGFloat = 22
    /// Helpers riding on the working blocks, 0...3.
    var helpers: Int = 0
    /// Live, or one fixed frame (for a gallery or a film strip).
    var frame: Frame = .live

    enum Frame: Equatable {
        case live
        /// The state `t` seconds in.
        case at(Double)
        /// `progress` (0...1) of the way from `from`'s still frame to the
        /// state's: one frame of a morph.
        case morph(from: StatusMarkState, progress: Double)
    }

    func makeUIView(context: Context) -> StatusMarkView { StatusMarkView() }

    func updateUIView(_ view: StatusMarkView, context: Context) {
        view.show(state, helpers: helpers, owner: context.environment.markOwner, size: size, frame: frame)
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: StatusMarkView, context: Context) -> CGSize? {
        CGSize(width: size, height: size)
    }
}

extension EnvironmentValues {
    /// Whose work the status marks inside show; it picks the loop a
    /// Working mark plays.
    @Entry var markOwner = MarkOwner.nobody
}

extension View {
    /// The status marks inside show the work of the thread or helper with
    /// this id: a thread's screen and its row, a helper's row and sheet.
    func markOwner(_ id: String) -> some View {
        environment(\.markOwner, MarkOwner(id: id))
    }
}

/// The view behind `StatusMark`. It keeps the state, when it began and
/// what it is morphing from; the pose on screen is always a function of
/// those and the time, so a frame never depends on the one before.
final class StatusMarkView: UIView {
    private(set) var state: StatusMarkState = .rest
    private var helpers = 0
    private var owner = MarkOwner.nobody
    private var size: CGFloat = 22
    private var frozen: StatusMark.Frame = .live
    private var shown = false
    /// The mark is in a view that is hidden for now: it draws nothing and
    /// costs nothing, and goes on from where its clock is when it is back.
    var isPaused = false {
        didSet { if isPaused != oldValue { refresh() } }
    }

    /// When the state began (`CACurrentMediaTime`).
    private var start: CFTimeInterval = 0
    /// What a morph leaves, and when it began.
    private var morph: (from: MarkPose, start: CFTimeInterval)?

    /// The still frame, when nothing moves.
    private let still = CALayer()
    /// The moving frames, only while something moves.
    private var live: CAMetalLayer?
    /// Frames handed to the live layer since it went up. The still frame
    /// stays behind the first, so the change leaves no gap, and goes with
    /// the second: left up, it would show through every frame after.
    private var liveFrames = 0

    /// Which of the two is up. Only ever one, but for the frame in which a
    /// mark that held still starts to move.
    var showsStill: Bool { !still.isHidden && still.contents != nil }
    var isLive: Bool { live != nil }

    init() {
        super.init(frame: .zero)
        isUserInteractionEnabled = false
        isAccessibilityElement = false
        accessibilityElementsHidden = true
        still.contentsGravity = .resize
        layer.addSublayer(still)
        // A new display scale is a new size in pixels.
        registerForTraitChanges([UITraitDisplayScale.self]) { (view: StatusMarkView, _: UITraitCollection) in
            view.setNeedsLayout()
            view.refresh()
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override var intrinsicContentSize: CGSize { CGSize(width: size, height: size) }

    // MARK: State

    func show(_ next: StatusMarkState, helpers nextHelpers: Int, owner nextOwner: MarkOwner, size nextSize: CGFloat, frame: StatusMark.Frame) {
        let now = CACurrentMediaTime()
        let helpers = min(3, max(0, nextHelpers))
        // SwiftUI asks again whenever the view around the mark is
        // re-evaluated. Nothing new: what is up (the still image, or the
        // live layer on the clock) is already right.
        if shown, next == state, helpers == self.helpers, nextOwner == owner, nextSize == size, frame == frozen { return }
        if nextSize != size { size = nextSize; invalidateIntrinsicContentSize(); setNeedsLayout() }
        frozen = frame
        // A new owner is a new loop only to a mark that is working.
        let newLoop = nextOwner != owner && (next == .work || state == .work)
        if !shown {
            shown = true
            state = next; self.helpers = helpers; owner = nextOwner
            // Appearing part way through (only Working does).
            start = now - nextOwner.lead(in: next)
        } else if next != state || helpers != self.helpers || newLoop {
            // Morph out of what is on screen now. Under Reduce Motion the
            // new state's still frame simply replaces the old one.
            if !Self.reduceMotion { morph = (pose(at: now), now) }
            // A new state, or a new loop, starts at its first frame.
            if next != state || newLoop { state = next; start = now }
            self.helpers = helpers
        }
        owner = nextOwner
        refresh()
    }

    /// The pose on screen at `now`.
    func pose(at now: CFTimeInterval) -> MarkPose {
        switch frozen {
        case .at(let t): return state.pose(at: t, helpers: helpers, loop: owner.loop)
        case .morph(let from, let u):
            return MarkPose.morph(from: from.still(helpers: helpers, loop: owner.loop), to: state.still(helpers: helpers, loop: owner.loop), progress: u)
        case .live: break
        }
        if Self.reduceMotion { return state.still(helpers: helpers, loop: owner.loop) }
        var p = state.pose(at: now - start, helpers: helpers, loop: owner.loop)
        if let morph {
            let u = (now - morph.start) / MarkPose.morphDuration
            if u < 1 { p = MarkPose.morph(from: morph.from, to: p, progress: max(0, u)) }
        }
        return p
    }

    /// Whether the mark changes after `now`.
    func moves(after now: CFTimeInterval) -> Bool {
        guard frozen == .live, !Self.reduceMotion else { return false }
        if let morph, now - morph.start < MarkPose.morphDuration { return true }
        switch state.motion {
        case .still: return false
        case .settles(let after): return now - start < after
        case .loops: return true
        }
    }

    static var reduceMotion: Bool { UIAccessibility.isReduceMotionEnabled }

    // MARK: Drawing

    /// The slot's side in pixels.
    private var slot: Double { Double(size * scale) }
    /// The drawing's side in pixels: the slot and the room around it, with
    /// the slot's parity, so the drawing sits on whole pixels and stays crisp.
    private var pixels: Int {
        let slotPixels = Int(slot.rounded()), side = Int((slot * MarkCamera.pad).rounded())
        return max(1, (side - slotPixels) % 2 == 0 ? side : side + 1)
    }
    private var scale: CGFloat { traitCollection.displayScale > 0 ? traitCollection.displayScale : 3 }

    /// Puts up the right kind of frame, and only one: the shared still
    /// image or a frozen frame when nothing moves, the live layer driven by
    /// the clock when something does, and nothing while a moving mark is
    /// paused or in no window (its still frame is not what it will show
    /// when it is back).
    func refresh() {
        guard shown else { return }
        let now = CACurrentMediaTime()
        guard moves(after: now) else {
            StatusMarkClock.shared.remove(self)
            showStill(now: now)
            return
        }
        if window != nil, !isPaused {
            startLive()
            StatusMarkClock.shared.add(self)
        } else {
            StatusMarkClock.shared.remove(self)
            showNothing()
        }
    }

    /// Called by the clock when the mark has stopped moving.
    func settle() {
        showStill(now: CACurrentMediaTime())
    }

    private func showStill(now: CFTimeInterval) {
        morph = nil
        guard let renderer = StatusMarkRenderer.shared else { return }
        let image: CGImage? = switch frozen {
        case .live: renderer.still(state, helpers: helpers, loop: owner.loop, slot: slot, pixels: pixels)
        case .at, .morph: renderer.image(of: pose(at: now), slot: slot, pixels: pixels)
        }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        still.contents = image
        still.contentsScale = scale
        still.isHidden = false
        live?.removeFromSuperlayer()
        live = nil
        CATransaction.commit()
    }

    private func showNothing() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        still.contents = nil
        still.isHidden = true
        live?.removeFromSuperlayer()
        live = nil
        CATransaction.commit()
    }

    /// Takes down the still frame a moving mark began from. Called once the
    /// live layer covers for it, or while the mark is off screen.
    func dropStill() {
        guard live != nil, !still.isHidden else { return }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        still.contents = nil
        still.isHidden = true
        CATransaction.commit()
    }

    private func startLive() {
        guard live == nil, let renderer = StatusMarkRenderer.shared else { return }
        let metal = CAMetalLayer()
        metal.device = renderer.device
        metal.pixelFormat = StatusMarkRenderer.pixelFormat
        metal.colorspace = renderer.colorSpace
        metal.isOpaque = false
        metal.framebufferOnly = true
        metal.contentsScale = scale
        metal.frame = drawingFrame
        metal.drawableSize = CGSize(width: pixels, height: pixels)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        layer.addSublayer(metal)
        live = metal
        liveFrames = 0
        CATransaction.commit()
    }

    /// Draws the frame for `now` into the live layer, in `commands`, and
    /// presents it with them.
    func encodeFrame(at now: CFTimeInterval, into commands: MTLCommandBuffer) {
        guard let live, let renderer = StatusMarkRenderer.shared, let drawable = live.nextDrawable() else { return }
        renderer.encode(pose(at: now), slot: slot, into: drawable.texture, commandBuffer: commands)
        commands.present(drawable)
        // The frame before this one is on the glass, in the place of the
        // still frame the mark began from.
        if liveFrames == 1 { dropStill() }
        liveFrames = min(liveFrames + 1, 2)
    }

    /// Whether any of the mark is inside its window's bounds.
    var isOnScreen: Bool {
        guard let window, !isHidden, alpha > 0 else { return false }
        return convert(drawingFrame, to: window).intersects(window.bounds)
    }

    private var drawingFrame: CGRect {
        let side = CGFloat(pixels) / scale
        return CGRect(x: (bounds.width - side) / 2, y: (bounds.height - side) / 2, width: side, height: side)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        still.frame = drawingFrame
        if let live {
            live.frame = drawingFrame
            live.contentsScale = scale
            live.drawableSize = CGSize(width: pixels, height: pixels)
        }
        CATransaction.commit()
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        StatusMarkClock.shared.track(self, inWindow: window != nil)
        refresh()
    }
}

/// The one display link behind every moving status mark.
///
/// It runs only while a moving mark is in a window and the scene is
/// active, asks for 60 frames a second (30 in Low Power Mode; these marks
/// are small and slow, and 120 would only spend power), and draws every
/// mark that is on screen into one command buffer.
@MainActor
final class StatusMarkClock {
    static let shared = StatusMarkClock()

    /// The marks that move, and so are drawn each frame.
    private var marks: [ObjectIdentifier: StatusMarkView] = [:]
    /// Every mark in a window, moving or not: they decide again when
    /// Reduce Motion changes.
    private let inWindows = NSHashTable<StatusMarkView>.weakObjects()
    private var link: CADisplayLink?
    private var active = true
    private var observers: [NSObjectProtocol] = []
    private let signposts = OSSignposter(subsystem: "dev.nanode.app", category: "StatusMark")

    /// Debug figures for the gallery's bench: ticks and the time spent in them.
    private(set) var stats = Stats()
    struct Stats { var ticks = 0, drawn = 0; var seconds: Double = 0 }
    func resetStats() { stats = Stats() }

    private init() {
        let center = NotificationCenter.default
        func on(_ name: Notification.Name, _ act: @escaping @MainActor (StatusMarkClock) -> Void) {
            observers.append(center.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { if let self { act(self) } }
            })
        }
        on(UIScene.didActivateNotification) { $0.active = true; $0.update() }
        on(UIScene.willDeactivateNotification) { $0.active = false; $0.update() }
        on(.NSProcessInfoPowerStateDidChange) { $0.link?.preferredFrameRateRange = Self.rate }
        // Every mark decides again: moving ones settle on their still
        // frame, and still frames of loops start moving.
        on(UIAccessibility.reduceMotionStatusDidChangeNotification) { clock in
            for mark in clock.inWindows.allObjects { mark.refresh() }
        }
    }

    func track(_ mark: StatusMarkView, inWindow: Bool) {
        if inWindow { inWindows.add(mark) } else { inWindows.remove(mark) }
    }

    func add(_ mark: StatusMarkView) {
        guard marks.updateValue(mark, forKey: ObjectIdentifier(mark)) == nil else { return }
        update()
    }

    func remove(_ mark: StatusMarkView) {
        guard marks.removeValue(forKey: ObjectIdentifier(mark)) != nil else { return }
        update()
    }

    private static var rate: CAFrameRateRange {
        ProcessInfo.processInfo.isLowPowerModeEnabled ? .exactly(30) : .exactly(60)
    }

    private func update() {
        let run = active && !marks.isEmpty
        if run && link == nil {
            let link = CADisplayLink(target: self, selector: #selector(tick))
            link.preferredFrameRateRange = Self.rate
            link.add(to: .main, forMode: .common)
            self.link = link
        } else if !run, let link {
            link.invalidate()
            self.link = nil
        }
    }

    @objc private func tick(_ link: CADisplayLink) {
        let state = signposts.beginInterval("tick")
        let began = CACurrentMediaTime()
        // The moment this frame will be on the glass.
        let now = link.targetTimestamp
        var drawn = 0
        var settled: [StatusMarkView] = []
        if let commands = StatusMarkRenderer.shared?.makeCommandBuffer() {
            for mark in marks.values {
                if !mark.moves(after: now) { settled.append(mark); continue }
                guard mark.isOnScreen else { mark.dropStill(); continue }
                mark.encodeFrame(at: now, into: commands)
                drawn += 1
            }
            if drawn > 0 { commands.commit() }
        }
        for mark in settled {
            marks.removeValue(forKey: ObjectIdentifier(mark))
            mark.settle()
        }
        if !settled.isEmpty { update() }
        stats.ticks += 1
        stats.drawn += drawn
        stats.seconds += CACurrentMediaTime() - began
        signposts.endInterval("tick", state)
    }
}
