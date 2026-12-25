import SwiftUI
import UIKit

/// The reader: a text view that scrolls down, on a page that scrolls
/// sideways, with the line numbers over both at the left edge.
///
/// A text view lays its text out to its own width (UIKit keeps its text
/// container as wide as the view), so an unwrapped document is a text view
/// as wide as its widest line, and the sideways scrolling is the page's.
final class CodeReaderView: UIView, UITextViewDelegate {
    private let page = UIScrollView()
    let text = CodeTextView()
    private let gutter = CodeGutterView()
    private let glass = FocusGlass()
    private var document: CodeDocument?
    private var wraps = true
    /// The line it opens at, held on to until the reader scrolls: the page
    /// gets its size and its bars after its text.
    private var opensAt: Int?
    /// The lines a diff's files start at, in order.
    private var files: [Int] = []
    /// Room under the text, for that line to be at the top however little
    /// follows it.
    private var room: CGFloat = 0
    private let look: CodeLook
    private var metrics: CodeMetrics
    /// It stays at its end, until the reader scrolls away from there.
    private var isAtEnd: Bool { didSet { if isAtEnd != oldValue { tellHeight() } } }
    var grew: (CGFloat) -> Void = { _ in }
    private var toldHeight: CGFloat = 0
    private let startsAtEnd: Bool
    /// How much of the lower end cannot be seen.
    var outOfSight: CGFloat = 0 {
        didSet { if outOfSight != oldValue { placeText() } }
    }

    init(_ look: CodeLook, startsAtEnd: Bool) {
        self.look = look
        self.startsAtEnd = startsAtEnd
        isAtEnd = startsAtEnd
        metrics = CodeMetrics(look, traits: UITraitCollection.current)
        super.init(frame: .zero)
        text.showsVerticalScrollIndicator = look == .page
        page.showsVerticalScrollIndicator = false
        page.indicatorStyle = .white
        page.scrollsToTop = false
        page.contentInsetAdjustmentBehavior = .never
        page.delegate = self
        text.contentInsetAdjustmentBehavior = .never
        text.delegate = self
        gutter.isUserInteractionEnabled = false
        gutter.backgroundColor = .clear
        gutter.metrics = metrics
        page.addSubview(text)
        addSubview(page)
        addSubview(gutter)
        addSubview(glass)
        registerForTraitChanges([UITraitPreferredContentSizeCategory.self]) { (view: CodeReaderView, _) in
            view.metrics = CodeMetrics(view.look, traits: view.traitCollection)
            view.gutter.metrics = view.metrics
            if let document = view.document {
                view.document = nil
                view.show(document, wraps: view.wraps, at: view.opensAt)
            }
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    func show(_ document: CodeDocument, wraps: Bool, at line: Int?) {
        let changed = document.id != self.document?.id
        guard changed || wraps != self.wraps else { return }
        if changed { (opensAt, room) = (line, 0) }
        // Turning wrapping on or off keeps the same line at the top.
        let anchor = changed ? nil : text.topCharacter()
        self.document = document
        self.wraps = wraps
        gutter.isHidden = !document.numbered
        files = document.fileStarts.values.sorted()
        text.textContainerInset = metrics.inset(document)
        if changed { text.show(document, metrics: metrics) }
        page.contentOffset.x = 0
        setNeedsLayout()
        layoutIfNeeded()
        if let anchor { text.scroll(toCharacter: anchor) }
    }

    /// The text view's width: the screen when lines wrap; unwrapped, the
    /// widest line, up to `CodeMetrics.widestPage`.
    private var pageWidth: CGFloat {
        guard let document, !wraps else { return bounds.width }
        let inset = text.textContainerInset
        let width = inset.left + CGFloat(document.widestColumns + 1) * metrics.advance + inset.right
        return max(bounds.width, min(width.rounded(.up), CodeMetrics.widestPage))
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        page.frame = bounds
        let size = CGSize(width: pageWidth, height: bounds.height)
        if text.frame.size != size { text.frame = CGRect(origin: .zero, size: size) }
        page.contentSize = size
        let start = bounds.width > 0 ? opensAt.flatMap { document?.lineStarts[$0] } : nil
        if let start {
            room = max(
                0, bounds.height - safeAreaInsets.top - safeAreaInsets.bottom - text.height(fromCharacter: start))
        }
        placeText()
        page.horizontalScrollIndicatorInsets = UIEdgeInsets(top: 0, left: 0, bottom: safeAreaInsets.bottom, right: 0)
        if let start { text.scroll(toCharacter: start, margin: text.textContainerInset.top) }
        placeIndicator()
        placeGutter()
        glass.frame = bounds
        placeFocus()
        tellHeight()
    }

    /// Not during the update that laid it out.
    private func tellHeight() {
        let height = isAtEnd ? text.contentSize.height : 0
        guard startsAtEnd, height != toldHeight else { return }
        toldHeight = height
        Task { grew(height) }
    }

    /// Room for the bars, and for what cannot be seen of it.
    private func placeText() {
        let inset = UIEdgeInsets(
            top: safeAreaInsets.top, left: 0, bottom: safeAreaInsets.bottom + room + outOfSight, right: 0)
        if text.contentInset != inset { text.contentInset = inset }
        if isAtEnd { text.scrollToEnd() }
    }

    func scrollViewWillBeginDragging(_ scrollView: UIScrollView) {
        opensAt = nil
        isAtEnd = false
    }

    func scrollViewDidEndDecelerating(_ scrollView: UIScrollView) { isAtEnd = startsAtEnd && text.isAtEnd }

    func scrollViewDidEndDragging(_ scrollView: UIScrollView, willDecelerate: Bool) {
        if !willDecelerate { scrollViewDidEndDecelerating(scrollView) }
    }

    func scrollViewDidScroll(_ scrollView: UIScrollView) {
        if scrollView === text {
            placeGutter()
            placeFocus()
        } else {
            placeIndicator()
            // The numbers have no ground of their own for the code to pass under.
            gutter.alpha = 1 - page.contentOffset.x.ramp(0, 24)
        }
    }

    /// The file that is read has the focus: the one it was opened at, until
    /// it is scrolled.
    private func placeFocus() {
        glass.isHidden = true
        guard files.count > 1, let document else { return }
        let insets = text.contentInset, height = bounds.height - insets.top - safeAreaInsets.bottom
        let most = text.contentSize.height + insets.top + insets.bottom - bounds.height
        guard let reading = FileFocus.reading(at: text.contentOffset.y + insets.top, of: most, height: height) else {
            return
        }
        glass.isHidden = false
        glass.turn(
            to: insets.top + (opensAt == nil ? reading : text.textContainerInset.top),
            of: text.tops(ofLines: files, in: document))
    }

    /// The text view's scroll bar, at the right edge of what is on screen
    /// rather than of the page.
    private func placeIndicator() {
        let right = max(0, text.bounds.width - page.contentOffset.x - page.bounds.width)
        text.verticalScrollIndicatorInsets = UIEdgeInsets(
            top: safeAreaInsets.top, left: 0, bottom: safeAreaInsets.bottom, right: right)
    }

    private func placeGutter() {
        guard let document, document.numbered else { return }
        gutter.frame = CGRect(
            x: 0, y: 0, width: metrics.gutterWidth(lastLine: document.lastLine), height: bounds.height)
        gutter.lines = text.visibleLineNumbers(document)
    }
}
