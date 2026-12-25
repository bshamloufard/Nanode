import SwiftUI
import UIKit

/// The prototype's one-line menu row, with Nanode's live status mark. A
/// row is shown again and again as the list scrolls and its thread changes.
final class SidebarRow: UIButton {
    enum Style { case home, more, heading, pinned, active, history, message }

    var onTap: (() -> Void)?

    private let titleView = UILabel()
    private let icon = UIImageView()
    private var mark: StatusMarkView?
    private let unread = UIView()
    private var softTitle: UIImageView?
    private var style: Style?

    /// The dot of a thread with something unread.
    private static let dot: CGFloat = 6

    override init(frame: CGRect) {
        super.init(frame: frame)
        layer.cornerRadius = Radius.sidebarRow
        titleView.adjustsFontForContentSizeCategory = true
        titleView.lineBreakMode = .byClipping
        addSubview(titleView)
        icon.tintColor = UIColor(Palette.text)
        addSubview(icon)
        unread.isHidden = true
        unread.backgroundColor = UIColor(Palette.text)
        unread.layer.cornerRadius = Self.dot / 2
        unread.isUserInteractionEnabled = false
        addSubview(unread)
        isAccessibilityElement = true
        addAction(UIAction { [weak self] _ in self?.onTap?() }, for: .touchUpInside)
    }

    required init?(coder: NSCoder) { fatalError() }

    /// A shortcut, a heading or a message. With no `onTap` it is not a control.
    func show(_ title: String, style: Style, onTap: (() -> Void)? = nil) {
        set(title: title, style: style)
        self.onTap = onTap
        menu = nil
        unread.isHidden = true
        accessibilityLabel = title
        accessibilityIdentifier = nil
        // "More" keeps its place and look, but has nothing to open yet.
        isEnabled = style != .more
        isUserInteractionEnabled = onTap != nil
        accessibilityTraits =
            switch style {
            case .heading: .header
            case .message: .staticText
            case .more: [.button, .notEnabled]
            default: .button
            }
    }

    /// A thread. Its mark moves only while the list is `live`.
    func show(_ row: ThreadRowState, style: Style, selected: Bool, live: Bool) {
        set(title: row.title, style: style)
        isEnabled = true
        isUserInteractionEnabled = true
        accessibilityLabel = row.accessibilityText
        accessibilityIdentifier = "thread.\(row.id)"
        accessibilityTraits = selected ? [.button, .selected] : .button
        if unread.isHidden == row.unread {
            unread.isHidden = !row.unread
            setNeedsLayout()
        }
        mark?.isPaused = !live
        mark?.show(row.mark, owner: row.id)
    }

    func setLive(_ live: Bool) { mark?.isPaused = !live }

    private func set(title: String, style: Style) {
        if title != titleView.text {
            titleView.text = title
            dropSoftTitle()
        }
        guard style != self.style else { return }
        self.style = style
        titleView.font = Self.font(style)
        titleView.textColor = UIColor(style == .message ? Palette.textSecondary : Palette.text)
        icon.image = Self.icon(style)
        icon.sizeToFit()
        icon.center = style.isLarge ? CGPoint(x: 30, y: 28) : CGPoint(x: 29.5, y: 24)
        if style == .active, mark == nil {
            let view = StatusMarkView(size: .row)
            view.frame.origin = CGPoint(x: 13, y: 13)
            addSubview(view)
            mark = view
        } else if style != .active {
            mark?.removeFromSuperview()
            mark = nil
        }
        dropSoftTitle()
        setNeedsLayout()
    }

    private func dropSoftTitle() {
        softTitle?.removeFromSuperview()
        softTitle = nil
        titleView.alpha = 1
    }

    /// Its lines have a fixed height, so past these the words stop growing.
    static let largestText: CGFloat = 23
    private static let largestLargeText: CGFloat = 30

    private static func font(_ style: Style) -> UIFont {
        if style.isLarge { return TypeStyle.place.uiFont(weight: .medium, maximum: largestLargeText) }
        return TypeStyle.headline.uiFont(weight: style == .heading ? .medium : .regular, maximum: largestText)
    }

    private static func icon(_ style: Style) -> UIImage? {
        switch style {
        case .home: house
        case .more:
            UIImage(
                systemName: "circle.grid.2x2",
                withConfiguration: UIImage.SymbolConfiguration(pointSize: 23, weight: .semibold))
        case .pinned: bubble
        default: nil
        }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let start = style?.textInset ?? 0
        let end = unread.isHidden ? bounds.width + 30 : bounds.width - 28
        let frame = CGRect(x: start, y: 0, width: max(1, end - start), height: bounds.height)
        if titleView.frame != frame {
            titleView.frame = frame
            dropSoftTitle()
        }
        unread.frame = CGRect(x: bounds.width - 20, y: bounds.midY - Self.dot / 2, width: Self.dot, height: Self.dot)
    }

    /// Soften text at the status bar without blurring the status bar itself.
    func soften(visibleCenterY: CGFloat) {
        guard !titleView.bounds.isEmpty else { return }
        let amount = ((61 - visibleCenterY) / 25).unit
        guard softTitle != nil || (amount > 0 && visibleCenterY > -20) else { return }
        if softTitle == nil {
            let label = titleView
            // Draw just the shadow into the image. The sharp glyphs are outside its bounds.
            let image = UIGraphicsImageRenderer(size: label.bounds.size).image { _ in
                let shadow = NSShadow()
                shadow.shadowOffset = CGSize(width: 0, height: 48)
                shadow.shadowBlurRadius = 3.7
                shadow.shadowColor = label.textColor
                let y = (label.bounds.height - label.font.lineHeight) / 2 - 48
                ((label.text ?? "") as NSString).draw(
                    at: CGPoint(x: 0, y: y),
                    withAttributes: [
                        .font: label.font as Any, .foregroundColor: label.textColor as Any, .shadow: shadow,
                    ])
            }
            let blurred = UIImageView(image: image)
            blurred.frame = label.frame
            addSubview(blurred)
            softTitle = blurred
        }
        titleView.alpha = 1 - amount
        softTitle?.alpha = amount
    }

    override var isHighlighted: Bool {
        didSet {
            backgroundColor = isHighlighted ? UIColor(Palette.fillQuiet) : .clear
        }
    }
}

private extension SidebarRow.Style {
    var isLarge: Bool { self == .home || self == .more }

    var textInset: CGFloat {
        switch self {
        case .home, .more: 60
        case .pinned, .active: 54
        case .heading, .history, .message: 16
        }
    }
}

// The rounded outline icons from the SideBar prototype.
private extension SidebarRow {
    static func lineIcon(_ size: CGFloat, stroke: CGFloat, draw: (CGContext) -> Void) -> UIImage {
        UIGraphicsImageRenderer(size: CGSize(width: size, height: size)).image { renderer in
            let c = renderer.cgContext
            c.scaleBy(x: size / 24, y: size / 24)
            c.setLineCap(.round)
            c.setLineJoin(.round)
            c.setLineWidth(stroke)
            c.setStrokeColor(UIColor.white.cgColor)
            draw(c)
        }.withRenderingMode(.alwaysTemplate)
    }

    static let house = lineIcon(24, stroke: 2.25) { c in
        c.move(to: CGPoint(x: 2.4, y: 19))
        c.addLine(to: CGPoint(x: 2.4, y: 10.6))
        c.addQuadCurve(to: CGPoint(x: 4.1, y: 7.1), control: CGPoint(x: 2.4, y: 8.4))
        c.addLine(to: CGPoint(x: 9.9, y: 2.7))
        c.addQuadCurve(to: CGPoint(x: 14.1, y: 2.7), control: CGPoint(x: 12, y: 1.2))
        c.addLine(to: CGPoint(x: 19.9, y: 7.1))
        c.addQuadCurve(to: CGPoint(x: 21.6, y: 10.6), control: CGPoint(x: 21.6, y: 8.4))
        c.addLine(to: CGPoint(x: 21.6, y: 19))
        c.addQuadCurve(to: CGPoint(x: 19, y: 21.5), control: CGPoint(x: 21.6, y: 21.5))
        c.addLine(to: CGPoint(x: 15, y: 21.5))
        c.addArc(center: CGPoint(x: 12, y: 17.5), radius: 3, startAngle: 0, endAngle: -.pi, clockwise: true)
        c.addLine(to: CGPoint(x: 9, y: 21.5))
        c.addLine(to: CGPoint(x: 5, y: 21.5))
        c.addQuadCurve(to: CGPoint(x: 2.4, y: 19), control: CGPoint(x: 2.4, y: 21.5))
        c.closePath()
        c.strokePath()
    }

    static let bubble = lineIcon(18, stroke: 2.05) { c in
        c.move(to: CGPoint(x: 3.8, y: 17.6))
        c.addCurve(to: CGPoint(x: 12, y: 2.3), control1: CGPoint(x: -0.6, y: 11), control2: CGPoint(x: 4, y: 2.3))
        c.addCurve(to: CGPoint(x: 22, y: 12), control1: CGPoint(x: 17.5, y: 2.3), control2: CGPoint(x: 22, y: 6.6))
        c.addCurve(to: CGPoint(x: 7, y: 20.4), control1: CGPoint(x: 22, y: 19.6), control2: CGPoint(x: 14, y: 24))
        c.addLine(to: CGPoint(x: 3, y: 21.3))
        c.closePath()
        c.strokePath()
    }
}
