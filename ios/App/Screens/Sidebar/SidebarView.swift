import UIKit

/// The list moves with the finger. The glass tools stay put, including
/// when the list is scrolled partway through a long thread history.
final class SidebarView: UIView {
    var actions = AppActions.none
    var onDismiss: (() -> Void)?
    var onSettings: (() -> Void)?
    /// A search began: the keyboard is coming up for it.
    var onSearch: (() -> Void)?
    var confirmDelete: ((ThreadRowState) -> Void)?
    /// What scrolls, for the swipe to take precedence over.
    var scroll: UIScrollView { list.scroll }

    private let list = SidebarList()
    private let tools = SidebarTools()
    private let strip = UIButton()
    private var state: SidebarState?
    /// Where the whole list was when a search began.
    private var offsetBeforeSearch: CGFloat?

    /// From the bottom of the screen to the tools, with no keyboard up.
    private static let toolsBottom: CGFloat = 38

    override init(frame: CGRect) {
        super.init(frame: frame)
        accessibilityViewIsModal = true

        addSubview(list)
        list.onHome = { [weak self] in self?.goHome() }
        list.onSelect = { [weak self] row in
            self?.actions.selectThread(row.id)
            self?.onDismiss?()
        }
        list.menu = { [weak self] row, pinned in self?.menu(for: row, pinned: pinned) ?? UIMenu() }

        strip.accessibilityLabel = "Close threads"
        strip.addAction(UIAction { [weak self] _ in self?.onDismiss?() }, for: .touchUpInside)
        addSubview(strip)

        addSubview(tools)
        tools.account.addAction(
            UIAction { [weak self] _ in
                self?.endEditing(true)
                self?.onSettings?()
            }, for: .touchUpInside)
        tools.create.addAction(UIAction { [weak self] _ in self?.goHome() }, for: .touchUpInside)
        tools.search.addTarget(self, action: #selector(searchChanged), for: .editingChanged)
        tools.search.addAction(UIAction { [weak self] _ in self?.onSearch?() }, for: .editingDidBegin)

        tools.translatesAutoresizingMaskIntoConstraints = false
        let bottom = tools.bottomAnchor.constraint(equalTo: keyboardLayoutGuide.topAnchor, constant: -Spacing.snug)
        bottom.priority = .defaultHigh
        NSLayoutConstraint.activate([
            tools.leadingAnchor.constraint(equalTo: leadingAnchor, constant: Layout.edge),
            tools.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -Layout.edge),
            tools.heightAnchor.constraint(equalToConstant: Layout.barButton),
            tools.bottomAnchor.constraint(lessThanOrEqualTo: bottomAnchor, constant: -Self.toolsBottom),
            bottom,
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    override var isHidden: Bool {
        didSet {
            guard oldValue != isHidden else { return }
            list.isLive = !isHidden
            if isHidden, tools.search.hasText {
                tools.search.text = nil
                searchChanged()
            }
        }
    }

    func configure(_ next: SidebarState) {
        guard state != next else { return }
        state = next
        tools.configure(next)
        list.show(next, matching: query)
    }

    /// The start screen has recent chats and the new-thread composer.
    private func goHome() {
        actions.newThread()
        onDismiss?()
    }

    private func menu(for row: ThreadRowState, pinned: Bool) -> UIMenu {
        UIMenu(children: [
            UIAction(title: pinned ? "Unpin" : "Pin", image: UIImage(systemName: pinned ? "pin.slash" : "pin")) {
                [weak self] _ in self?.actions.setPinned(row.id, !pinned)
            },
            UIAction(title: "Archive", image: UIImage(systemName: "archivebox")) { [weak self] _ in
                self?.actions.archive(row.id)
            },
            UIAction(title: "Delete…", image: UIImage(systemName: "trash"), attributes: .destructive) { [weak self] _ in
                self?.confirmDelete?(row)
            },
        ])
    }

    // MARK: Search

    private var query: String {
        (tools.search.text ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// Results start at the top. Clearing the search goes back to where the
    /// list was.
    @objc private func searchChanged() {
        guard let state else { return }
        if !query.isEmpty && offsetBeforeSearch == nil { offsetBeforeSearch = scroll.contentOffset.y }
        list.show(state, matching: query)
        scroll.layoutIfNeeded()
        let offset = query.isEmpty ? (offsetBeforeSearch ?? 0) : 0
        scroll.contentOffset.y = min(max(0, offset), max(0, scroll.contentSize.height - scroll.bounds.height))
        if query.isEmpty { offsetBeforeSearch = nil }
    }

    // MARK: Layout

    override func layoutSubviews() {
        super.layoutSubviews()
        strip.frame = CGRect(
            x: bounds.width - SidebarList.margin, y: 0, width: SidebarList.margin, height: bounds.height)
        // The search field spans the row. The list ends above it, so neither
        // text nor an invisible thread hit target sits behind a glass control.
        let height = max(0, tools.frame.minY)
        list.bounds.size = CGSize(width: bounds.width, height: height)
        list.center = CGPoint(x: bounds.midX, y: height / 2)
        list.top = safeAreaInsets.top
    }

    func apply(offset: CGFloat, listOpacity: CGFloat, toolsOpacity: CGFloat) {
        list.alpha = listOpacity
        list.transform = CGAffineTransform(translationX: offset, y: 0)
        tools.alpha = toolsOpacity
    }
}
