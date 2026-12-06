import SwiftUI

// The design language's fixed values. A screen never writes a corner
// radius, an edge margin, a control height or a shadow of its own: it names
// one of these. Changing a value here changes it everywhere.
//
// The layers, back to front:
//
// 1. Backdrop (`Palette.backdrop`): what panels slide over. The thread list
//    sits directly on it.
// 2. Surface (`Palette.background`): a panel or a system sheet.
// 3. Content: cards, panels, wells and fields (`Surfaces.swift`). Never glass.
// 4. Navigation: Liquid Glass. Header controls, floating bars, bottom
//    sheets and the toast, and nothing else.

/// Corner radii. Every rounded rectangle is continuous (`.rounded(_:)`).
nonisolated enum Radius {
    /// Key caps, code wells, thumbnails: the smallest things with corners.
    static let inset: CGFloat = 10
    /// Rows that highlight, and panels inside a card or a sheet.
    static let row: CGFloat = 16
    /// Cards and the machine's screen and terminal.
    static let card: CGFloat = 22
    /// Floating glass bars. A one-row bar is as tall as twice this at most,
    /// so it reads as a capsule; a taller bar keeps the same corners.
    static let bar: CGFloat = 28
    /// Bottom sheets, and a panel while it is away from its place.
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
    /// The navigation layer's distance from the screen's edge: header
    /// controls and floating bars share one left and right edge.
    static let edge: CGFloat = 12
    /// The reading column: timeline text, headings, list text.
    static let margin: CGFloat = 20
    /// Pages inside a system sheet (their cards pad 16 again inside).
    static let pageMargin: CGFloat = 16
    /// A custom bottom sheet's distance from the screen's edge.
    static let sheetInset: CGFloat = 8

    /// The smallest thing a finger is asked to hit.
    static let tapTarget: CGFloat = 44
    /// A one-row floating bar.
    static let barHeight: CGFloat = 56
    /// A row in a card of rows.
    static let rowHeight: CGFloat = 50
    /// A text field on the content layer.
    static let fieldHeight: CGFloat = 48
    /// Padding inside a card or a panel.
    static let cardPadding: CGFloat = 16
    /// A pressable row's own horizontal padding. Inset by `rowInset`, its
    /// text lands on `margin`.
    static let rowPadding: CGFloat = 12
    static let rowInset: CGFloat = margin - rowPadding
}

/// The two shadows: under a floating bar, and under a sheet or a panel.
enum Elevation {
    case bar
    case sheet

    fileprivate var opacity: Double {
        switch self {
        case .bar: 0.4
        case .sheet: 0.5
        }
    }

    fileprivate var radius: CGFloat {
        switch self {
        case .bar: 14
        case .sheet: 24
        }
    }
}

extension View {
    /// The shadow of something that floats over content.
    func elevation(_ elevation: Elevation, visible: Bool = true) -> some View {
        shadow(color: .black.opacity(visible ? elevation.opacity : 0), radius: elevation.radius, y: 8)
    }
}

extension Shape where Self == RoundedRectangle {
    /// A continuous rounded rectangle with one of `Radius`'s values.
    static func rounded(_ radius: CGFloat) -> RoundedRectangle {
        RoundedRectangle(cornerRadius: radius, style: .continuous)
    }
}
