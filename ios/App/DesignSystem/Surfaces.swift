import SwiftUI

// What things sit on. Content sits on cards, panels, wells and fields;
// navigation sits on Liquid Glass. A screen picks a surface by name and
// never builds one from a colour and a radius.
//
// Every surface here is a grey. None takes a state's hue: a card that
// needs the user says so with a mark and its words, not with a tint or a
// coloured outline (`docs/ios-colour.md`).

// MARK: - Content layer

extension View {
    /// A card: the timeline's steps, artifacts and approvals, a settings
    /// section. `padding` is the card's own inset (`Layout.cardPadding`
    /// for free content, less when it holds rows that pad themselves).
    /// `joins`: the edges at which it goes on into the part above or below,
    /// for a card that is drawn row by row.
    func card(padding: CGFloat = 0, joins: Edge.Set = []) -> some View {
        self.padding(Edge.Set.all.subtracting(joins), padding)
            .background(Palette.card, in: .rounded(Radius.card, joins: joins))
    }

    /// A panel inside a card or a sheet, or a notice in the timeline.
    func panel(padding: CGFloat = Layout.cardPadding) -> some View {
        self.padding(padding)
            .background(Palette.fillQuiet, in: .rounded(Radius.row))
    }

    /// A row in a card of rows: the card's inset, and at least a row's height.
    func listRow(alignment: Alignment = .center) -> some View {
        padding(.horizontal, Layout.cardPadding)
            .frame(maxWidth: .infinity, minHeight: Layout.rowHeight, alignment: alignment)
    }

    /// A caption under or over a card, on the card's inset. A `flag` marks
    /// it as a warning or an error (`flagged`) and brings the words up a
    /// level, so they are read.
    func cardCaption(_ color: Color = Palette.textTertiary, flag: Tone? = nil) -> some View {
        flagged(flag)
            .type(.caption)
            .foregroundStyle(flag == nil ? color : Palette.textSecondary)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, Layout.cardPadding)
    }

    /// A recess for monospaced text: a command, its output, a prompt. It
    /// is the page's own grey, seen through the card.
    func well() -> some View {
        padding(.horizontal, Spacing.m - Spacing.xxs)
            .padding(.vertical, Spacing.s)
            .background(Palette.background, in: .rounded(Radius.inset))
    }

    /// A text field on the content layer: one height, one shape.
    func inputField() -> some View {
        foregroundStyle(Palette.text)
            .padding(.horizontal, Spacing.l)
            .frame(height: Layout.fieldHeight)
            .background(Palette.raised, in: .capsule)
    }

    /// A one-pixel hairline around what its place cannot set apart by
    /// lightness: imagery (the machine's screen), whose own colours could
    /// run into the place behind it, and the terminal, which is the same
    /// grey as the panel it sits on. Cards and panels never take one.
    ///
    /// While `focused`, it is the focus ring instead: two points of the
    /// user's colour, solid, saying the user's input goes here. That ring
    /// is the one edge in the app that takes a hue.
    func outlined<S: InsettableShape>(in shape: S, focused: Bool = false) -> some View {
        modifier(Outline(shape: shape, focused: focused))
    }
}

private struct Outline<S: InsettableShape>: ViewModifier {
    let shape: S
    let focused: Bool
    @Environment(\.pixelLength) private var pixel

    func body(content: Content) -> some View {
        content.overlay {
            shape
                .strokeBorder(focused ? Tone.user.color : Palette.hairline, lineWidth: focused ? 2 : pixel)
                .allowsHitTesting(false)
        }
    }
}

/// The label over a group: a card's header, a section's title, a field's name.
struct SectionLabel: View {
    let text: String
    var color: Color = Palette.textTertiary

    init(_ text: String, color: Color = Palette.textTertiary) {
        self.text = text
        self.color = color
    }

    var body: some View {
        Text(text)
            .type(.label)
            .foregroundStyle(color)
            .accessibilityAddTraits(.isHeader)
    }
}

/// A hairline between rows: one pixel, whatever the display's scale.
struct RowDivider: View {
    var inset: CGFloat = Layout.cardPadding
    @Environment(\.pixelLength) private var pixel

    var body: some View {
        Rectangle().fill(Palette.hairline).frame(height: pixel).padding(.leading, inset)
    }
}

// MARK: - Navigation layer

extension View {
    /// Liquid Glass, made one way. It belongs to the navigation layer only
    /// (header controls, floating bars, the toast), and it is clear: the
    /// system's own. The page dims under the bars; what floats where it
    /// does not (`overPictures`) is smoked, or small glass turns white over
    /// a white picture, and what is on it is gone.
    func navGlass<S: Shape>(in shape: S, interactive: Bool = false, overPictures: Bool = false) -> some View {
        glassEffect(.regular.tint(overPictures ? Palette.shade : nil).interactive(interactive), in: shape)
    }

    /// A bar that floats over content at the bottom of a panel: the
    /// composer, the machine's bars. One row of it is a capsule; more rows
    /// keep the same corners. The bar itself never changes: what it
    /// reports is said by the mark and the words inside it.
    func floatingBar() -> some View {
        frame(minHeight: Layout.barHeight)
            .navGlass(in: .rounded(Radius.bar))
            .elevation(.bar)
    }

    /// Places floating bars at the bottom of a panel, on the navigation
    /// layer's edge. `onKeyboard`, while the user writes in them: the
    /// keyboard holds the bottom and the bars ride on it, as close to it
    /// and to the screen's sides as a sheet is (`Layout.sheetInset`).
    func floatingBarInset(onKeyboard: Bool = false) -> some View {
        padding(.horizontal, onKeyboard ? Layout.sheetInset : Layout.edge)
            .padding(.bottom, onKeyboard ? Layout.sheetInset : Layout.edgeVertical)
    }
}
