import UIKit

/// The threads, under their headings. Only the rows on screen exist, and a
/// change touches only the rows that look different for it, so the list
/// costs the same with ten threads as with a thousand.
final class SidebarList: UIView, UICollectionViewDelegateFlowLayout {
    nonisolated enum Item: Hashable {
        case home, more, message
        case heading(SidebarState.Section.Kind)
        case thread(String)
    }

    /// The strip beside the list, where the thread behind it shows.
    static let margin: CGFloat = 38
    private static let inset = Spacing.m
    /// The gap between one section and the next.
    private static let gap: CGFloat = 24
    private static let row: CGFloat = 48
    /// The two shortcuts at the top.
    private static let largeRow: CGFloat = 56
    /// The middle of the first row, from the top of the list.
    private static let firstMiddle: CGFloat = 52

    var onHome: (() -> Void)?
    var onSelect: ((ThreadRowState) -> Void)?
    var menu: ((ThreadRowState, _ pinned: Bool) -> UIMenu)?

    /// The room above the first row.
    var top: CGFloat = 0 {
        didSet { if top != oldValue { layout.invalidateLayout() } }
    }

    /// Off while the list is hidden: its marks stop.
    var isLive = false {
        didSet {
            guard isLive != oldValue else { return }
            for case let cell as Cell in scroll.visibleCells { cell.row.setLive(isLive) }
        }
    }

    let scroll: UICollectionView
    private let layout = UICollectionViewFlowLayout()
    private let edges = CALayer()
    private var threads: [String: Entry] = [:]
    private var message = ""
    private var source: UICollectionViewDiffableDataSource<Int, Item>!

    /// All that a thread's row shows.
    private struct Entry: Equatable {
        var row: ThreadRowState
        var selected: Bool
        var pinned: Bool

        var style: SidebarRow.Style {
            switch row.group {
            case .earlier: pinned ? .pinned : .history
            case .needsYou, .running: .active
            }
        }
    }

    override init(frame: CGRect) {
        layout.minimumLineSpacing = 0
        layout.minimumInteritemSpacing = 0
        scroll = ScrollView(frame: .zero, collectionViewLayout: layout)
        super.init(frame: frame)
        scroll.backgroundColor = .clear
        scroll.contentInsetAdjustmentBehavior = .never
        scroll.showsVerticalScrollIndicator = false
        scroll.alwaysBounceVertical = true
        scroll.delaysContentTouches = true
        scroll.scrollsToTop = false
        scroll.keyboardDismissMode = .onDrag
        scroll.delegate = self
        addSubview(scroll)
        layer.mask = edges

        let cell = UICollectionView.CellRegistration<Cell, Item> { [weak self] cell, _, item in
            self?.configure(cell.row, for: item)
        }
        source = UICollectionViewDiffableDataSource(collectionView: scroll) { view, path, item in
            view.dequeueConfiguredReusableCell(using: cell, for: path, item: item)
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    // MARK: What it shows

    func show(_ state: SidebarState, matching query: String) {
        let old = threads
        threads = [:]
        message = state.rows.isEmpty ? "No threads yet" : "No matching threads"

        var items: [[Item]] = query.isEmpty ? [[.home, .more]] : []
        let sections = state.sections(matching: query)
        if sections.isEmpty { items.append([.message]) }
        for section in sections {
            for row in section.rows {
                threads[row.id] = Entry(row: row, selected: row.id == state.selectedID, pinned: section.kind == .pinned)
            }
            items.append([.heading(section.kind)] + section.rows.map { .thread($0.id) })
        }

        var next = NSDiffableDataSourceSnapshot<Int, Item>()
        for (index, section) in items.enumerated() {
            next.appendSections([index])
            next.appendItems(section, toSection: index)
        }
        let shown = source.snapshot()
        next.reconfigureItems(
            shown.itemIdentifiers.filter { item in
                switch item {
                case .thread(let id): threads[id] != nil && threads[id] != old[id]
                case .message: sections.isEmpty
                case .home, .more, .heading: false
                }
            })
        guard
            next.itemIdentifiers != shown.itemIdentifiers || next.numberOfSections != shown.numberOfSections
                || !next.reconfiguredItemIdentifiers.isEmpty
        else { return }
        source.apply(next, animatingDifferences: false)
        softenTitles()
    }

    private func configure(_ view: SidebarRow, for item: Item) {
        switch item {
        case .home: view.show("Home", style: .home) { [weak self] in self?.onHome?() }
        case .more: view.show("More", style: .more)
        case .message: view.show(message, style: .message)
        case .heading(let kind): view.show(kind.rawValue, style: .heading)
        case .thread(let id):
            guard let entry = threads[id] else { return }
            view.show(entry.row, style: entry.style, selected: entry.selected, live: isLive)
            view.onTap = { [weak self] in self?.onSelect?(entry.row) }
            view.menu = menu?(entry.row, entry.pinned)
        }
    }

    // MARK: Layout

    override func layoutSubviews() {
        super.layoutSubviews()
        if scroll.frame != bounds {
            if scroll.frame.width != bounds.width { layout.invalidateLayout() }
            scroll.frame = bounds
            fadeEdges()
        }
        softenTitles()
    }

    private func height(_ item: Item?) -> CGFloat { item == .home || item == .more ? Self.largeRow : Self.row }

    func collectionView(_ view: UICollectionView, layout: UICollectionViewLayout, sizeForItemAt path: IndexPath)
        -> CGSize
    {
        CGSize(
            width: max(1, bounds.width - Self.margin - 2 * Self.inset), height: height(source.itemIdentifier(for: path))
        )
    }

    func collectionView(_ view: UICollectionView, layout: UICollectionViewLayout, insetForSectionAt section: Int)
        -> UIEdgeInsets
    {
        let first = source.itemIdentifier(for: IndexPath(item: 0, section: section))
        // The first row's middle is at the same height, whichever row it is.
        return UIEdgeInsets(
            top: section == 0 ? top + Self.firstMiddle - height(first) / 2 : 0, left: Self.inset, bottom: Self.gap,
            right: Self.margin + Self.inset)
    }

    // MARK: Edges

    func scrollViewDidScroll(_ scrollView: UIScrollView) { softenTitles() }

    private func softenTitles() {
        for case let cell as Cell in scroll.visibleCells {
            cell.row.soften(visibleCenterY: cell.frame.midY - scroll.contentOffset.y)
        }
    }

    /// The list fades out under the status bar, above the bottom row and at
    /// its trailing edge. One image does all three, stretched between the
    /// top and the bottom, and stays put while the list scrolls.
    private func fadeEdges() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        let width = bounds.width
        if edges.frame.width != width, width > 0 {
            let top: CGFloat = 61, bottom: CGFloat = 32, height = top + 1 + bottom
            edges.contents =
                UIGraphicsImageRenderer(size: CGSize(width: width, height: height)).image { renderer in
                    func fade(_ stops: [(at: CGFloat, alpha: CGFloat)], to end: CGPoint, length: CGFloat) {
                        let colors = stops.map { UIColor(white: 0, alpha: $0.alpha).cgColor } as CFArray
                        guard
                            let gradient = CGGradient(
                                colorsSpace: nil, colors: colors, locations: stops.map { $0.at / length })
                        else { return }
                        renderer.cgContext.drawLinearGradient(gradient, start: .zero, end: end, options: [])
                    }
                    fade(
                        [(0, 0), (33, 0.80), (top, 1), (top + 1, 1), (height - 15, 0.63), (height, 0)],
                        to: CGPoint(x: 0, y: height), length: height)
                    renderer.cgContext.setBlendMode(.destinationIn)
                    fade(
                        [(0, 1), (width - Self.margin - 24, 1), (width - Self.margin, 0), (width, 0)],
                        to: CGPoint(x: width, y: 0), length: width)
                }.cgImage
            edges.contentsCenter = CGRect(x: 0, y: top / height, width: 1, height: 1 / height)
            edges.contentsScale = traitCollection.displayScale
        }
        edges.frame = bounds
        CATransaction.commit()
    }

    private final class Cell: UICollectionViewCell {
        let row = SidebarRow()

        override init(frame: CGRect) {
            super.init(frame: frame)
            row.frame = contentView.bounds
            row.autoresizingMask = [.flexibleWidth, .flexibleHeight]
            contentView.addSubview(row)
        }

        required init?(coder: NSCoder) { fatalError() }
    }

    /// A drag can start after a row has already highlighted. A scroll view
    /// otherwise lets a button keep the touch for the rest of the gesture.
    private final class ScrollView: UICollectionView {
        override func touchesShouldCancel(in view: UIView) -> Bool {
            view is SidebarRow || super.touchesShouldCancel(in: view)
        }
    }
}
