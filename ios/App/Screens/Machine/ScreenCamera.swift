import CoreGraphics

/// How the machine's desktop is seen through the screen frame: a zoom and
/// the desktop point at the frame's centre.
///
/// The frame never shows past the desktop's edge. On an axis where the
/// zoomed desktop is smaller than the frame (at Fit), the desktop is centred
/// on that axis and the rest of the frame is letterbox.
///
/// Points are the frame's (the viewport); pixels are the desktop's.
nonisolated struct ScreenCamera: Equatable, Sendable {
    /// The machine's desktop, in pixels.
    static let desktop = CGSize(width: 1280, height: 800)
    /// Nearer than one point per pixel shows nothing more.
    static let maxZoom: CGFloat = 1
    /// The zoom of Close, before it is held between Fill and `maxZoom`.
    private static let closeZoom: CGFloat = 0.75

    /// The frame, in points.
    private(set) var viewport: CGSize
    /// Points per desktop pixel.
    private(set) var zoom: CGFloat
    /// The desktop pixel at the frame's centre.
    private(set) var centre: CGPoint

    /// At Fill, centred on the desktop's centre.
    init(viewport: CGSize = .zero) {
        self.viewport = viewport
        zoom = Self.maxZoom
        centre = CGPoint(x: Self.desktop.width / 2, y: Self.desktop.height / 2)
        zoom = zoom(of: .fill)
        clamp()
    }

    // MARK: Stops

    enum Stop: Sendable {
        /// The whole desktop.
        case fit
        /// The whole height, panned sideways.
        case fill
        /// Near enough to read and hit things.
        case close
    }

    /// Fit is the smaller of the two axis ratios and Fill the larger; Close
    /// is 0.75, never below Fill and never above `maxZoom`.
    func zoom(of stop: Stop) -> CGFloat {
        // A frame not laid out yet counts as one point, so nothing divides by zero.
        let x = max(viewport.width, 1) / Self.desktop.width
        let y = max(viewport.height, 1) / Self.desktop.height
        let fit = min(x, y)
        let upper = max(fit, Self.maxZoom)
        return switch stop {
        case .fit: fit
        case .fill: min(max(x, y), upper)
        case .close: min(max(Self.closeZoom, max(x, y)), upper)
        }
    }

    /// The stop the camera sits on, if any.
    private var currentStop: Stop? {
        [Stop.fill, .fit, .close].first { abs(zoom - zoom(of: $0)) <= zoom(of: $0) * 0.001 }
    }

    // MARK: Moves

    /// Goes to a stop, centred on `point` (desktop pixels) or, if nil, where it is.
    mutating func go(to stop: Stop, centredOn point: CGPoint? = nil) {
        zoom = zoom(of: stop)
        if let point { centre = point }
        clamp()
    }

    /// The frame changed size. A camera on a stop stays on it; otherwise it
    /// keeps its zoom and centre as far as the new frame allows.
    mutating func resize(to viewport: CGSize) {
        let stop = currentStop
        self.viewport = viewport
        if let stop { zoom = zoom(of: stop) }
        clamp()
    }

    /// A pinch step: the desktop point under `viewPoint` stays under it.
    mutating func zoom(by factor: CGFloat, about viewPoint: CGPoint) {
        guard factor.isFinite, factor > 0 else { return }
        let anchor = unclampedDesktopPoint(at: viewPoint)
        zoom *= factor
        clampZoom()
        centre = CGPoint(
            x: anchor.x - (viewPoint.x - viewport.width / 2) / zoom,
            y: anchor.y - (viewPoint.y - viewport.height / 2) / zoom
        )
        clamp()
    }

    /// The finger moved by `translation` points; the desktop moves with it.
    mutating func pan(by translation: CGSize) {
        centre.x -= translation.width / zoom
        centre.y -= translation.height / zoom
        clamp()
    }

    /// A double tap: at Close or nearer it goes back to Fill, otherwise to
    /// Close, keeping the point under the finger.
    mutating func toggle(at viewPoint: CGPoint) {
        let target: Stop = zoom >= zoom(of: .close) * 0.999 ? .fill : .close
        zoom(by: zoom(of: target) / zoom, about: viewPoint)
    }

    /// Pans just enough that `pointer` (desktop pixels) is at least `margin`
    /// points inside the frame on every side, as far as the desktop allows.
    mutating func follow(_ pointer: CGPoint, margin: CGFloat = 24) {
        let point = viewPoint(of: pointer)
        let low = CGPoint(x: margin, y: margin)
        let high = CGPoint(x: viewport.width - margin, y: viewport.height - margin)
        if point.x < low.x { centre.x += (point.x - low.x) / zoom }
        else if point.x > high.x { centre.x += (point.x - high.x) / zoom }
        if point.y < low.y { centre.y += (point.y - low.y) / zoom }
        else if point.y > high.y { centre.y += (point.y - high.y) / zoom }
        clamp()
    }

    // MARK: Reading it

    /// The desktop pixel under a point of the frame, held inside the desktop.
    func desktopPoint(at viewPoint: CGPoint) -> CGPoint {
        Self.clamped(unclampedDesktopPoint(at: viewPoint))
    }

    /// Where a desktop pixel sits in the frame, in points.
    func viewPoint(of desktopPoint: CGPoint) -> CGPoint {
        CGPoint(
            x: viewport.width / 2 + (desktopPoint.x - centre.x) * zoom,
            y: viewport.height / 2 + (desktopPoint.y - centre.y) * zoom
        )
    }

    /// Where the desktop's top-left corner sits in the frame: negative when
    /// panned in, positive on a letterboxed axis.
    var origin: CGPoint { viewPoint(of: .zero) }

    /// The part of the desktop the frame shows, in pixels.
    var visible: CGRect {
        let size = CGSize(width: viewport.width / zoom, height: viewport.height / zoom)
        let shown = CGRect(x: centre.x - size.width / 2, y: centre.y - size.height / 2, width: size.width, height: size.height)
        return shown.intersection(CGRect(origin: .zero, size: Self.desktop))
    }

    /// Some of the desktop is off-frame (never at Fit).
    var isCropped: Bool {
        let shown = visible
        return shown.width < Self.desktop.width - 0.5 || shown.height < Self.desktop.height - 0.5
    }

    /// Desktop pixels the pointer moves per point of trackpad slide: a full
    /// swipe crosses a little more than the frame at any zoom (1.6 at Close).
    var pointerGain: CGFloat { 1.2 / zoom }

    /// A point held inside the desktop's pixels.
    static func clamped(_ point: CGPoint) -> CGPoint {
        CGPoint(
            x: min(max(point.x, 0), desktop.width - 1),
            y: min(max(point.y, 0), desktop.height - 1)
        )
    }

    // MARK: Private

    private func unclampedDesktopPoint(at viewPoint: CGPoint) -> CGPoint {
        CGPoint(
            x: centre.x + (viewPoint.x - viewport.width / 2) / zoom,
            y: centre.y + (viewPoint.y - viewport.height / 2) / zoom
        )
    }

    private mutating func clampZoom() {
        let fit = zoom(of: .fit)
        zoom = zoom.isFinite ? min(max(zoom, fit), max(fit, Self.maxZoom)) : fit
    }

    /// Every move ends here: the zoom between Fit and `maxZoom`, and the
    /// centre where the frame stays on the desktop, or on the desktop's
    /// centre on an axis the frame is wider than.
    private mutating func clamp() {
        clampZoom()
        centre.x = Self.clamp(centre.x, span: viewport.width / zoom, length: Self.desktop.width)
        centre.y = Self.clamp(centre.y, span: viewport.height / zoom, length: Self.desktop.height)
    }

    private static func clamp(_ value: CGFloat, span: CGFloat, length: CGFloat) -> CGFloat {
        guard value.isFinite, span < length else { return length / 2 }
        return min(max(value, span / 2), length - span / 2)
    }
}
