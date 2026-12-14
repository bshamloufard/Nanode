import SwiftUI
import UIKit

/// The prototype's one-line menu row, with Nanode's live status mark.
final class SidebarRow: UIButton {
    private let titleView = UILabel()
    private var softTitle: UIImageView?
    private var mark: StatusMarkView?
    private let unread = UIView()
    private let textInset: CGFloat

    enum Style { case shortcut, heading, active, history, message }

    init(_ title: String, style: Style, action: (() -> Void)? = nil) {
        switch style {
        case .shortcut: textInset = 60
        case .active: textInset = 44
        default: textInset = 16
        }
        super.init(frame: .zero)
        layer.cornerRadius = 15
        let foreground = UIColor(Palette.text)
        let large = style == .shortcut
        titleView.text = title
        let font = UIFont.systemFont(ofSize: large ? 24 : 17, weight: large || style == .heading ? .medium : .regular)
        titleView.font = UIFontMetrics(forTextStyle: large ? .title2 : .body)
            .scaledFont(for: font, maximumPointSize: large ? 30 : 23)
        titleView.adjustsFontForContentSizeCategory = true
        titleView.textColor = style == .message ? UIColor(Palette.textSecondary) : foreground
        titleView.lineBreakMode = .byClipping
        addSubview(titleView)
        if large {
            let icon = UIImageView(image: UIImage(systemName: "arrow.triangle.branch",
                withConfiguration: UIImage.SymbolConfiguration(pointSize: 20, weight: .semibold)))
            icon.center = CGPoint(x: 30, y: 28)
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
