import SwiftUI

// The small controls: icon buttons, the header's glass pill, chips, key
// caps and the send button. Each is drawn in one place, here.

/// What a round control sits on, which decides how it is drawn.
enum ControlSurface {
    /// On the navigation layer, over content: a 44 pt glass circle.
    case glass
    /// The same over a page that does not dim under it, as a thread's
    /// pictures (`navGlass`).
    case smokedGlass
    /// Inside a row: the symbol alone, with a 44 pt target.
    case plain
}

extension View {
    /// Draws a glyph as a round control on `surface`. For a `Menu`'s label;
    /// buttons use `IconButton`.
    @ViewBuilder
    func iconControl(_ surface: ControlSurface = .glass) -> some View {
        switch surface {
        case .glass, .smokedGlass:
            frame(width: Layout.tapTarget, height: Layout.tapTarget)
                .navGlass(in: .circle, interactive: true, overPictures: surface == .smokedGlass)
        case .plain:
            frame(width: Layout.tapTarget, height: Layout.tapTarget)
                .contentShape(.rect)
        }
    }

    /// A glass capsule the height of a header button, for what a header
    /// says in words (a thread's title, a lost connection).
    func headerPill(interactive: Bool = true) -> some View {
        padding(.horizontal, Spacing.l)
            .padding(.vertical, Spacing.xs)
            .frame(minHeight: Layout.tapTarget)
            .navGlass(in: .capsule, interactive: interactive)
    }
}

/// A symbol at a control's size and colour.
struct Glyph: View {
    let systemName: String
    var size: IconSize = .medium
    var color: Color = Palette.text

    init(_ systemName: String, size: IconSize = .medium, color: Color = Palette.text) {
        self.systemName = systemName
        self.size = size
        self.color = color
    }

    var body: some View {
        Image(systemName: systemName)
            .icon(size)
            .foregroundStyle(color)
            .accessibilityHidden(true)
    }
}

/// A round button that is only a symbol (or a drawn glyph).
struct IconButton<Label: View>: View {
    let label: String
    var surface: ControlSurface = .glass
    let action: () -> Void
    @ViewBuilder var glyph: () -> Label

    var body: some View {
        Button(action: action) {
            glyph().iconControl(surface)
        }
        .buttonStyle(.press(.icon))
        .accessibilityLabel(label)
    }
}

extension IconButton where Label == Glyph {
    /// - Parameters:
    ///   - label: what VoiceOver says.
    init(
        _ systemName: String, label: String, surface: ControlSurface = .glass, action: @escaping () -> Void
    ) {
        self.init(label: label, surface: surface, action: action) {
            Glyph(systemName, size: Self.glyphSize(surface), color: Self.glyphColor(surface))
        }
    }

    private static func glyphSize(_ surface: ControlSurface) -> IconSize {
        switch surface {
        case .glass, .smokedGlass: .medium
        case .plain: .small
        }
    }

    private static func glyphColor(_ surface: ControlSurface) -> Color {
        switch surface {
        case .plain: Palette.textSecondary
        case .glass, .smokedGlass: Palette.text
        }
    }
}

/// The three-bar menu glyph (16, 16 and 10 pt bars).
struct MenuGlyph: View {
    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.snug) {
            bar(16)
            bar(10)
        }
        .frame(width: 16)
        .accessibilityHidden(true)
    }

    private func bar(_ width: CGFloat) -> some View {
        RoundedRectangle(cornerRadius: 1).fill(Palette.text).frame(width: width, height: 1.6)
    }
}
