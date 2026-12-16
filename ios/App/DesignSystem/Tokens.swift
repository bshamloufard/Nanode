import SwiftUI
import UIKit

// The design language's fixed values. A screen never writes a corner
// radius, an edge margin, a control height or a shadow of its own: it names
// one of these. Changing a value here changes it everywhere.
//
// The layers, back to front. Nearer is lighter; that is the whole of depth
// until something floats (see `Elevation`).
//
// 1. Backdrop (`Palette.backdrop`): what panels slide over. The thread list
//    sits directly on it.
// 2. Surface (`Palette.background`): a panel or a system sheet.
// 3. Content: cards, panels, wells and fields (`Surfaces.swift`). Never glass.
// 4. Navigation: Liquid Glass. Header controls, floating bars, bottom
//    sheets and the toast, and nothing else. Glass stays clear: it takes no
//    hue and no coloured ring.

/// Corner radii. Every rounded rectangle is continuous (`.rounded(_:)`).
nonisolated enum Radius {
    /// Key caps, code wells, thumbnails: the smallest things with corners.
    static let inset: CGFloat = 10
    /// Rows that highlight, and panels inside a card or a sheet.
    static let row: CGFloat = 16
    /// Cards, the machine's screen and its trackpad.
    static let card: CGFloat = 22
    /// Floating glass bars. A one-row bar is as tall as twice this at most,
    /// so it reads as a capsule; a taller bar keeps the same corners.
    static let bar: CGFloat = 28
    /// A panel while it is away from its place.
    static let sheet: CGFloat = 40
    /// A panel at rest: the display's own corners.
    static let display: CGFloat = 60
}

/// Spacing, on a 4 pt grid.
nonisolated enum Spacing {
    static let xxs: CGFloat = 2
    static let xs: CGFloat = 4
    static let s: CGFloat = 8
    static let m: CGFloat = 12
    static let l: CGFloat = 16
    static let xl: CGFloat = 20
    static let xxl: CGFloat = 28
}

/// Where things sit, and how big controls are.
nonisolated enum Layout {
    /// A panel's one left and right edge. Header controls, floating bars,
    /// headings, the timeline's text and list text all start and end on it,
    /// so everything on a panel lines up in one column.
    static let edge: CGFloat = 20
    /// The space between the top safe area and a header's controls, and
    /// between the bottom bars and the bottom safe area.
    static let edgeVertical: CGFloat = Spacing.xs
    /// Pages inside a system sheet (their cards pad 16 again inside).
    static let pageMargin: CGFloat = 16
    /// A surface's distance from the screen's edge where it hugs it (a bar
    /// over the keyboard, the panel's deck).
    static let sheetInset: CGFloat = 8

    /// The smallest thing a finger is asked to hit.
    static let tapTarget: CGFloat = 44
    /// A key of a key row as drawn, inside its tap target.
    static let keyCap: CGFloat = 36
    /// A round control on a panel's bottom row (the thread list's account
    /// and new-thread buttons): the large action button's height.
    static let largeControl: CGFloat = 52
    /// A one-row floating bar.
    static let barHeight: CGFloat = 56
    /// The padding inside a floating bar. A control in it is drawn at 36 pt
    /// inside a 44 pt target, so its fill lands 10 pt in: concentric with
    /// the bar's corners (`Radius.bar` 28 = 18 + 10).
    static let barInset: CGFloat = 6
    /// Where text in a floating bar starts: on a chip's label.
    static let barText: CGFloat = Spacing.l
    /// A row in a card of rows.
    static let rowHeight: CGFloat = 50
    /// A text field on the content layer.
    static let fieldHeight: CGFloat = 48
    /// Padding inside a card or a panel.
    static let cardPadding: CGFloat = 16
    /// A pressable row's own horizontal padding. Inset by `rowInset`, its
    /// text lands on `edge` and its highlight reaches past it.
    static let rowPadding: CGFloat = 12
    static let rowInset: CGFloat = edge - rowPadding
}

/// The two shadows: under a floating bar, and under a sheet or a panel.
///
/// Only what floats over content casts one. Light comes from above, so a
/// shadow falls straight down, and it is two layers: a tight one that pins
/// the edge to what is under it, and a wide one that says how far up the
/// thing floats. Black only: a shadow never takes a hue and nothing glows.
enum Elevation {
    case bar
    case sheet

    var contact: Double {
        switch self {
        case .bar: 0.35
        case .sheet: 0.45
        }
    }

    var ambient: (opacity: Double, radius: CGFloat, y: CGFloat) {
        switch self {
        case .bar: (0.32, 12, 6)
        case .sheet: (0.45, 28, 12)
        }
    }
}

extension View {
    /// The shadow of something that floats over content.
    func elevation(_ elevation: Elevation, visible: Bool = true) -> some View {
        let ambient = elevation.ambient
        return shadow(color: .black.opacity(visible ? elevation.contact : 0), radius: 1, y: 1)
            .shadow(color: .black.opacity(visible ? ambient.opacity : 0), radius: ambient.radius, y: ambient.y)
    }
}

/// The sheet's shadow under a panel that moves (the main panel, the
/// machine), drawn by Core Animation from the panel's outline.
///
/// `.elevation` on a view makes the GPU draw that view off screen, every
/// frame it moves, to find the edge its shadow follows: for a panel, the
/// whole screen, twice. Here the edge is given (`shadowPath`), so only the
/// shadow is drawn, and Core Animation keeps it while the panel slides.
/// The same two layers and values as `.elevation(.sheet)`. Put it behind
/// an opaque panel clipped to a rounded rectangle of `radius`.
struct PanelShadow: UIViewRepresentable, @MainActor Animatable {
    var radius: CGFloat
    /// 0 none … 1 the whole shadow. It fades as the panel comes to rest.
    var strength: CGFloat

    var animatableData: AnimatablePair<CGFloat, CGFloat> {
        get { AnimatablePair(radius, strength) }
        set { (radius, strength) = (newValue.first, newValue.second) }
    }

    func makeUIView(context: Context) -> PanelShadowView { PanelShadowView() }

    func updateUIView(_ view: PanelShadowView, context: Context) {
        view.update(radius: radius, strength: strength)
    }
}

final class PanelShadowView: UIView {
    private let contact = CALayer()
    private let ambient = CALayer()
    private var radius: CGFloat = 0

    init() {
        super.init(frame: .zero)
        isUserInteractionEnabled = false
        let sheet = Elevation.sheet
        // The wide one under the tight one, as `.elevation` stacks them.
        for (layer, offset, blur) in [(ambient, sheet.ambient.y, sheet.ambient.radius), (contact, 1, 1)] {
            layer.shadowColor = UIColor.black.cgColor
            layer.shadowOffset = CGSize(width: 0, height: offset)
            layer.shadowRadius = blur
            layer.shadowOpacity = 0
            self.layer.addSublayer(layer)
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    func update(radius: CGFloat, strength: CGFloat) {
        let sheet = Elevation.sheet
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        contact.shadowOpacity = Float(sheet.contact * strength)
        ambient.shadowOpacity = Float(sheet.ambient.opacity * strength)
        if radius != self.radius {
            self.radius = radius
            updatePaths()
        }
        CATransaction.commit()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        updatePaths()
        CATransaction.commit()
    }

    private func updatePaths() {
        // SwiftUI's continuous rounded rectangle, so the shadow's edge is
        // the panel's.
        let path = RoundedRectangle(cornerRadius: radius, style: .continuous).path(in: bounds).cgPath
        for layer in [contact, ambient] {
            layer.frame = bounds
            layer.shadowPath = path
        }
    }
}

extension Shape where Self == RoundedRectangle {
    /// A continuous rounded rectangle with one of `Radius`'s values.
    static func rounded(_ radius: CGFloat) -> RoundedRectangle {
        RoundedRectangle(cornerRadius: radius, style: .continuous)
    }
}

extension Shape where Self == UnevenRoundedRectangle {
    /// The same, square at the edges where it goes on into the next one.
    static func rounded(_ radius: CGFloat, joins: Edge.Set) -> UnevenRoundedRectangle {
        let top = joins.contains(.top) ? 0 : radius
        let bottom = joins.contains(.bottom) ? 0 : radius
        return UnevenRoundedRectangle(
            topLeadingRadius: top, bottomLeadingRadius: bottom, bottomTrailingRadius: bottom, topTrailingRadius: top,
            style: .continuous)
    }
}
