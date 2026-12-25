import SwiftUI
import UIKit

/// The stationary glass row, faded as a unit by PanelTransition.
final class SidebarTools: UIView {
    let account = UIButton(type: .system)
    let search = UITextField()
    let create = UIButton(type: .system)
    private let alert = UIView()

    /// The account's letter, and the dot on it that says something is wrong.
    private static let letter: CGFloat = 19
    private static let dot: CGFloat = 10
    /// The search field's glyph, and the room it has before the words.
    private static let magnifier: CGFloat = 17
    private static let magnifierRoom: CGFloat = 42

    override init(frame: CGRect) {
        super.init(frame: frame)
        let foreground = UIColor(Palette.text)
        account.accessibilityLabel = "Account and settings"
        account.tintColor = foreground
        account.titleLabel?.font = .systemFont(ofSize: Self.letter, weight: .semibold)

        alert.isUserInteractionEnabled = false
        alert.backgroundColor = UIColor(Tone.failed.color)
        alert.layer.cornerRadius = Self.dot / 2
        alert.layer.borderWidth = 2
        alert.layer.borderColor = UIColor(Palette.backdrop).cgColor
        alert.frame = CGRect(x: 37, y: 1, width: Self.dot, height: Self.dot)

        let magnifier = UIImageView(
            image: UIImage(
                systemName: "magnifyingglass",
                withConfiguration: UIImage.SymbolConfiguration(pointSize: Self.magnifier, weight: .medium)))
        magnifier.tintColor = UIColor(Palette.textSecondary)
        let leading = UIView(frame: CGRect(x: 0, y: 0, width: Self.magnifierRoom, height: Layout.barButton))
        magnifier.center = CGPoint(x: Layout.barButton / 2, y: Layout.barButton / 2)
        leading.addSubview(magnifier)
        search.leftView = leading
        search.leftViewMode = .always
        search.accessibilityLabel = "Search threads"
        search.attributedPlaceholder = NSAttributedString(
            string: "Search",
            attributes: [
                .foregroundColor: UIColor(Palette.textSecondary)
            ])
        search.textColor = foreground
        search.tintColor = foreground
        search.font = TypeStyle.headline.uiFont(maximum: SidebarRow.largestText)
        search.adjustsFontForContentSizeCategory = true
        search.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        search.autocapitalizationType = .none
        search.autocorrectionType = .no
        search.returnKeyType = .search
        search.clearButtonMode = .always
        search.addTarget(self, action: #selector(submit), for: .editingDidEndOnExit)

        create.accessibilityLabel = "New thread"
        create.tintColor = UIColor(Palette.onPrimary)
        create.setImage(
            UIImage(
                systemName: "square.and.pencil",
                withConfiguration: UIImage.SymbolConfiguration(pointSize: IconSize.large.points, weight: .medium)),
            for: .normal)
        create.backgroundColor = foreground
        create.layer.cornerRadius = Layout.barButton / 2

        let stack = UIStackView(arrangedSubviews: [pill(account), pill(search), create])
        stack.spacing = Spacing.sm
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        addSubview(alert)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: topAnchor),
            stack.leadingAnchor.constraint(equalTo: leadingAnchor),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor),
            account.widthAnchor.constraint(equalTo: heightAnchor),
            create.widthAnchor.constraint(equalTo: heightAnchor),
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    @objc private func submit() { search.resignFirstResponder() }

    func configure(_ state: SidebarState) {
        let initial = state.accountName.trimmingCharacters(in: .whitespacesAndNewlines).prefix(1).uppercased()
        account.setTitle(initial, for: .normal)
        account.setImage(initial.isEmpty ? UIImage(systemName: "person.fill") : nil, for: .normal)
        let offline = state.connection == .offline
        let spent = (state.budgetFraction ?? 0) >= 1
        alert.isHidden = !offline && !spent
        account.accessibilityValue = offline ? "Offline" : (spent ? "Budget reached" : nil)
    }

    private func pill(_ control: UIControl) -> UIView {
        let glass = UIVisualEffectView(effect: UIGlassEffect(style: .regular))
        glass.cornerConfiguration = .capsule()
        glass.contentView.layer.cornerRadius = Layout.barButton / 2
        glass.contentView.backgroundColor = UIColor(Palette.fillQuiet)
        control.translatesAutoresizingMaskIntoConstraints = false
        glass.contentView.addSubview(control)
        NSLayoutConstraint.activate([
            control.topAnchor.constraint(equalTo: glass.contentView.topAnchor),
            control.bottomAnchor.constraint(equalTo: glass.contentView.bottomAnchor),
            control.leadingAnchor.constraint(equalTo: glass.contentView.leadingAnchor),
            control.trailingAnchor.constraint(equalTo: glass.contentView.trailingAnchor),
        ])
        return glass
    }
}
