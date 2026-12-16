import UIKit

/// The list moves with the finger. The glass tools stay put, including
/// when the scroll view is partway through a long thread history.
final class SidebarView: UIView, UIScrollViewDelegate {
    let scroll: UIScrollView = ThreadScrollView()
    var actions = AppActions.none
    var onDismiss: (() -> Void)?
    var onSettings: (() -> Void)?
    var confirmDelete: ((ThreadRowState) -> Void)?

    private let tools = SidebarTools()
    private let list = UIView()
    private let strip = UIButton()
    private let fade = CAGradientLayer()
    private let trailing = CAGradientLayer()
    private var state: SidebarState?
    private var lastSize: CGSize = .zero
    private var top: CGFloat = 0
    private var savedOffset: CGFloat?

    override init(frame: CGRect) {
        super.init(frame: frame)
        scroll.delegate = self
        scroll.contentInsetAdjustmentBehavior = .never
        scroll.showsVerticalScrollIndicator = false
        scroll.alwaysBounceVertical = true
        scroll.delaysContentTouches = true
        scroll.scrollsToTop = false
        scroll.keyboardDismissMode = .onDrag
        scroll.layer.mask = fade
        list.layer.mask = trailing
        addSubview(scroll)
        scroll.addSubview(list)
        strip.accessibilityLabel = "Close threads"
        strip.addAction(UIAction { [weak self] _ in self?.onDismiss?() }, for: .touchUpInside)
        addSubview(strip)
        accessibilityViewIsModal = true

        addSubview(tools)
        tools.account.addAction(UIAction { [weak self] _ in
            self?.endEditing(true)
            self?.onSettings?()
        }, for: .touchUpInside)
        tools.create.addAction(UIAction { [weak self] _ in self?.goHome() }, for: .touchUpInside)
        tools.search.addTarget(self, action: #selector(searchChanged), for: .editingChanged)

        tools.translatesAutoresizingMaskIntoConstraints = false
        let bottom = tools.bottomAnchor.constraint(equalTo: keyboardLayoutGuide.topAnchor, constant: -6)
        bottom.priority = .defaultHigh
        NSLayoutConstraint.activate([
            tools.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 20),
            tools.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -20),
            tools.heightAnchor.constraint(equalToConstant: 48),
            tools.bottomAnchor.constraint(lessThanOrEqualTo: bottomAnchor, constant: -38),
            bottom
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    // A hidden ancestor alone would keep the live status marks on their
    // Metal clock. Detach just the rows, preserving the scroller's offset.
    override var isHidden: Bool {
        didSet {
            guard oldValue != isHidden else { return }
            if isHidden {
                list.removeFromSuperview()
                if tools.search.hasText {
                    tools.search.text = nil
                    searchChanged()
                }
            } else {
                scroll.addSubview(list)
            }
        }
    }

    func configure(_ next: SidebarState) {
        guard state != next else { return }
        let rowsChanged = state?.rows != next.rows || state?.selectedID != next.selectedID
            || state?.pinnedIDs != next.pinnedIDs
        state = next
        tools.configure(next)
        if rowsChanged { reloadList() }
    }

    /// The start screen has recent chats and the new-thread composer.
    private func goHome() {
        actions.newThread()
        onDismiss?()
    }

    private var query: String {
        (tools.search.text ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
    }

    @objc private func searchChanged() {
        if !query.isEmpty && savedOffset == nil { savedOffset = scroll.contentOffset.y }
        reloadList()
        layoutIfNeeded()
        let offset = query.isEmpty ? (savedOffset ?? 0) : 0
        scroll.contentOffset.y = min(max(0, offset), max(0, scroll.contentSize.height - scroll.bounds.height))
        if query.isEmpty { savedOffset = nil }
    }

    private func reloadList() {
        lastSize = .zero
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard bounds.width > 62, bounds.height > 0, let state else { return }
        let w = bounds.width
        // The search field spans the row. Fade before it so neither text
        // nor an invisible thread hit target sits behind a glass control.
        let h = max(0, tools.frame.minY)
        strip.frame = CGRect(x: w - 38, y: 0, width: 38, height: bounds.height)
        scroll.bounds.size = CGSize(width: w, height: h)
        scroll.center = CGPoint(x: bounds.midX, y: h / 2)
        updateFade()

        guard lastSize != bounds.size || top != safeAreaInsets.top else { return }
        lastSize = bounds.size
        top = safeAreaInsets.top
        let listWidth = w - 38
        list.subviews.forEach { $0.removeFromSuperview() }

        var y = top + 52
        func add(_ row: SidebarRow, height: CGFloat = 48) {
            row.frame = CGRect(x: 12, y: y - height / 2, width: listWidth - 24, height: height)
            list.addSubview(row)
            row.layoutIfNeeded()
            y += height
        }

        let filter = query
        if filter.isEmpty {
            add(SidebarRow("Home", style: .home) { [weak self] in self?.goHome() }, height: 56)
            add(SidebarRow("More", style: .more), height: 56)
            y += 20
        }
        let sections = state.sections(matching: filter)
        if sections.isEmpty {
            add(SidebarRow(state.rows.isEmpty ? "No threads yet" : "No matching threads", style: .message))
        }
        for section in sections {
            add(SidebarRow(section.kind.rawValue, style: .heading))
            for row in section.rows {
                add(threadRow(row, selected: row.id == state.selectedID, pinned: section.kind == .pinned))
            }
            y += 24
        }
        list.frame = CGRect(x: 0, y: 0, width: listWidth, height: y - 26)
        scroll.contentSize = CGSize(width: w, height: list.bounds.height)
        trailing.frame = list.bounds
        trailing.startPoint = CGPoint(x: 0, y: 0.5)
        trailing.endPoint = CGPoint(x: 1, y: 0.5)
        trailing.colors = [UIColor.black.cgColor, UIColor.clear.cgColor]
        trailing.locations = [NSNumber(value: 1 - 24 / Double(listWidth)), 1]
        updateTopRows()
    }

    private func threadRow(_ row: ThreadRowState, selected: Bool, pinned: Bool) -> SidebarRow {
        let style: SidebarRow.Style = switch row.group {
        case .earlier: pinned ? .pinned : .history
        case .needsYou, .running: .active
        }
        let button = SidebarRow(row.title, style: style) { [weak self] in
            self?.actions.selectThread(row.id)
            self?.onDismiss?()
        }
        button.configure(row, selected: selected)
        button.menu = UIMenu(children: [
            UIAction(title: pinned ? "Unpin" : "Pin", image: UIImage(systemName: pinned ? "pin.slash" : "pin")) {
                [weak self] _ in self?.actions.setPinned(row.id, !pinned)
            },
            UIAction(title: "Archive", image: UIImage(systemName: "archivebox")) { [weak self] _ in
                self?.actions.archive(row.id)
            },
            UIAction(title: "Delete…", image: UIImage(systemName: "trash"), attributes: .destructive) { [weak self] _ in
                self?.confirmDelete?(row)
            }
        ])
        return button
    }

    func scrollViewDidScroll(_ scrollView: UIScrollView) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        fade.frame = scrollView.bounds
        updateTopRows()
        CATransaction.commit()
    }

    private func updateTopRows() {
        for case let row as SidebarRow in list.subviews {
            row.soften(visibleCenterY: row.center.y - scroll.contentOffset.y)
        }
    }

    private func updateFade() {
        let h = scroll.bounds.height
        guard h > 0 else { return }
        fade.frame = scroll.bounds
        fade.colors = [0, 0.80, 1, 1, 0.63, 0].map { UIColor(white: 0, alpha: $0).cgColor }
        fade.locations = [0, 33, 61, h - 32, h - 15, h].map { NSNumber(value: Double($0 / h)) }
    }

    func apply(offset: CGFloat, listOpacity: CGFloat, toolsOpacity: CGFloat) {
        scroll.alpha = listOpacity
        scroll.transform = CGAffineTransform(translationX: offset, y: 0)
        tools.alpha = toolsOpacity
    }
}

/// A drag can start after a row has already highlighted. UIScrollView
/// otherwise lets a button keep the touch for the rest of the gesture.
private final class ThreadScrollView: UIScrollView {
    override func touchesShouldCancel(in view: UIView) -> Bool {
        view is SidebarRow || super.touchesShouldCancel(in: view)
    }
}
