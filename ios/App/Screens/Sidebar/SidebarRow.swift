import SwiftUI
import UIKit

/// The prototype's one-line menu row, with Nanode's live status mark.
final class SidebarRow: UIButton {
    private let titleView = UILabel()
    private var softTitle: UIImageView?
    private var mark: StatusMarkView?
    private let unread = UIView()
    private let textInset: CGFloat

    enum Style { case home, more, heading, pinned, active, history, message }

    init(_ title: String, style: Style, action: (() -> Void)? = nil) {
        switch style {
        case .home, .more: textInset = 60
        case .pinned, .active: textInset = 44
        default: textInset = 16
        }
        super.init(frame: .zero)
        layer.cornerRadius = 15
        let foreground = UIColor(Palette.text)
        let large = style == .home || style == .more
        titleView.text = title
        let font = UIFont.systemFont(ofSize: large ? 24 : 17, weight: large || style == .heading ? .medium : .regular)
        titleView.font = UIFontMetrics(forTextStyle: large ? .title2 : .body)
            .scaledFont(for: font, maximumPointSize: large ? 30 : 23)
        titleView.adjustsFontForContentSizeCategory = true
        titleView.textColor = style == .message ? UIColor(Palette.textSecondary) : foreground
        titleView.lineBreakMode = .byClipping
        addSubview(titleView)
        let image: UIImage? = switch style {
        case .home: Self.house
        case .more: UIImage(systemName: "circle.grid.2x2",
                            withConfiguration: UIImage.SymbolConfiguration(pointSize: 23, weight: .semibold))
        case .pinned: Self.bubble
        default: nil
        }
        if let image {
            let icon = UIImageView(image: image)
            icon.center = large ? CGPoint(x: 30, y: 28) : CGPoint(x: 26, y: 24)
            icon.tintColor = foreground
            addSubview(icon)
        } else if style == .active {
            let view = StatusMarkView()
            view.frame = CGRect(x: 16, y: 14, width: 20, height: 20)
            addSubview(view)
            mark = view
        }
        unread.isHidden = true
        unread.backgroundColor = foreground
        unread.layer.cornerRadius = 3
        unread.isUserInteractionEnabled = false
        addSubview(unread)

        accessibilityLabel = title
        isAccessibilityElement = true
        if let action {
            addAction(UIAction { _ in action() }, for: .touchUpInside)
        } else if style == .more {
            isEnabled = false
        } else {
            isUserInteractionEnabled = false
            accessibilityTraits = style == .heading ? .header : .staticText
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(_ row: ThreadRowState, selected: Bool) {
        accessibilityLabel = row.accessibilityText
        accessibilityIdentifier = "thread.\(row.id)"
        accessibilityTraits = selected ? [.button, .selected] : .button
        unread.isHidden = !row.unread
        mark?.show(row.mark, helpers: 0, owner: MarkOwner(id: row.id), size: 20, frame: .live)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let end = unread.isHidden ? bounds.width + 30 : bounds.width - 28
        let frame = CGRect(x: textInset, y: 0, width: max(1, end - textInset), height: bounds.height)
        if titleView.frame != frame {
            titleView.frame = frame
            softTitle?.removeFromSuperview()
            softTitle = nil
            titleView.alpha = 1
        }
        unread.frame = CGRect(x: bounds.width - 20, y: bounds.midY - 3, width: 6, height: 6)
    }

    /// Soften text at the status bar without blurring the status bar itself.
    func soften(visibleCenterY: CGFloat) {
        guard !titleView.bounds.isEmpty else { return }
        let amount = min(1, max(0, (61 - visibleCenterY) / 25))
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
                ((label.text ?? "") as NSString).draw(at: CGPoint(x: 0, y: y), withAttributes: [
                    .font: label.font as Any, .foregroundColor: label.textColor as Any, .shadow: shadow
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
