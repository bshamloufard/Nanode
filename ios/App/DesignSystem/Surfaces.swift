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
    func card(padding: CGFloat = 0) -> some View {
        self.padding(padding)
            .background(Palette.card, in: .rounded(Radius.card))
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

/// The line that opens a card of rows: its name, and what sums it up on
/// the right ("4 steps", a chevron).
struct CardHeader<Trailing: View>: View {
    /// The padding of a card that holds a header and pressable rows: with
    /// the rows' own padding, their text lands on `Layout.cardPadding`+2.
    static var rowsInset: CGFloat { Spacing.s - Spacing.xxs }

    let title: String
    @ViewBuilder var trailing: Trailing

    init(_ title: String, @ViewBuilder trailing: () -> Trailing) {
        self.title = title
        self.trailing = trailing()
    }

    var body: some View {
        HStack {
            Text(title)
            Spacer()
            trailing
        }
        .type(.label)
        .foregroundStyle(Palette.textTertiary)
        .padding(.horizontal, Layout.rowPadding)
        .padding(.top, Spacing.m)
        .padding(.bottom, Spacing.s)
        .accessibilityElement(children: .combine)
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
    /// (header controls, floating bars, bottom sheets, the toast). `tint`
    /// is a neutral that darkens it for reading, never a hue.
    func navGlass<S: Shape>(in shape: S, interactive: Bool = false, tint: Color? = nil) -> some View {
        var glass = Glass.regular
        if let tint { glass = glass.tint(tint) }
        if interactive { glass = glass.interactive() }
        return glassEffect(glass, in: shape)
    }

    /// A bar that floats over content at the bottom of a panel: the
    /// composer, the status pill, the machine's bars. One row of it is a
    /// capsule; more rows keep the same corners. The bar itself is always
    /// clear glass: what it reports is said by the mark and the words
    /// inside it.
    func floatingBar() -> some View {
        frame(minHeight: Layout.barHeight)
            .navGlass(in: .rounded(Radius.bar))
            .elevation(.bar)
    }

    /// Places floating bars at the bottom of a panel, on the navigation
    /// layer's edge.
    func floatingBarInset() -> some View {
        padding(.horizontal, Layout.edge)
            .padding(.bottom, Layout.edgeVertical)
    }
}

/// One of the app's two gradients, and like the other it is a mask: it
/// changes how much of something shows, never its hue.
///
/// A place's own colour, opaque at `edge` and clear at the other end, laid
/// under a floating header (or over a bottom row) so scrolled content
/// dissolves before it reaches the glass controls. The ramp is eased, not
/// linear: a straight ramp shows a line where it starts and where it ends.
struct EdgeFade: View {
    /// The edge the fade is solid at.
    var edge: VerticalEdge = .top
    var height: CGFloat = 120
    /// The colour of the place it sits on.
    var color: Color = Palette.background
    /// How far in from `edge` the fade stays opaque, as a fraction of its height.
    var solid: CGFloat = 0.45

    var body: some View {
        LinearGradient(
            stops: Self.stops(of: color, solid: solid),
            startPoint: edge == .top ? .top : .bottom, endPoint: edge == .top ? .bottom : .top
        )
        .frame(height: height)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }

    /// Opaque up to `solid`, then down to clear along a smoothstep sampled
    /// often enough that no segment shows.
    private static func stops(of color: Color, solid: CGFloat) -> [Gradient.Stop] {
        let samples = 12
        return [Gradient.Stop(color: color, location: 0)] + (0...samples).map { i in
            let t = CGFloat(i) / CGFloat(samples)
            let eased = t * t * (3 - 2 * t)
            return Gradient.Stop(color: color.opacity(1 - eased), location: solid + (1 - solid) * t)
        }
    }
}
