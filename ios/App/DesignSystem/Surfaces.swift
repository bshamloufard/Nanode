import SwiftUI

// What things sit on. Content sits on cards, panels, wells and fields;
// navigation sits on Liquid Glass. A screen picks a surface by name and
// never builds one from a colour and a radius.

// MARK: - Content layer

extension View {
    /// A card: the timeline's steps, artifacts and approvals, a settings
    /// section. `padding` is the card's own inset (`Layout.cardPadding`
    /// for free content, less when it holds rows that pad themselves).
    func card(padding: CGFloat = 0) -> some View {
        self.padding(padding)
            .background(Palette.card, in: .rounded(Radius.card))
    }

    /// A panel inside a card or a sheet, or a notice in the timeline:
    /// neutral, or washed in a state's colour, optionally outlined.
    func panel(tint: Color? = nil, outlined: Bool = false, padding: CGFloat = Layout.cardPadding) -> some View {
        self.padding(padding)
            .background(tint.map { Palette.wash(of: $0) } ?? Palette.fillQuiet, in: .rounded(Radius.row))
            .outline(outlined ? Palette.outline(of: tint ?? .white) : .clear, in: .rounded(Radius.row))
    }

    /// A row in a card of rows: the card's inset, and at least a row's height.
    func listRow(alignment: Alignment = .center) -> some View {
        padding(.horizontal, Layout.cardPadding)
            .frame(maxWidth: .infinity, minHeight: Layout.rowHeight, alignment: alignment)
    }

    /// A caption under or over a card, on the card's inset.
    func cardCaption(_ color: Color = Palette.textTertiary) -> some View {
        type(.caption)
            .foregroundStyle(color)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, Layout.cardPadding)
    }

    /// A recess for monospaced text: a command, its output, a prompt.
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
            .background(Palette.field, in: .capsule)
    }

    /// A one-point outline on a shape. Clear draws nothing.
    func outline<S: InsettableShape>(_ color: Color, in shape: S, lineWidth: CGFloat = 1) -> some View {
        overlay { shape.strokeBorder(color, lineWidth: lineWidth).allowsHitTesting(false) }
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

/// A hairline between rows.
struct RowDivider: View {
    var inset: CGFloat = Layout.cardPadding

    var body: some View {
        Rectangle().fill(Palette.hairline).frame(height: 0.5).padding(.leading, inset)
    }
}

// MARK: - Navigation layer

extension View {
    /// Liquid Glass, made one way. It belongs to the navigation layer only
    /// (header controls, floating bars, bottom sheets, the toast).
    func navGlass<S: Shape>(in shape: S, interactive: Bool = false, tint: Color? = nil) -> some View {
        var glass = Glass.regular
        if let tint { glass = glass.tint(tint) }
        if interactive { glass = glass.interactive() }
        return glassEffect(glass, in: shape)
    }

    /// A bar that floats over content at the bottom of a panel: the
    /// composer, the status pill, the machine's bars. One row of it is a
    /// capsule; more rows keep the same corners. `ring` outlines it in a
    /// state's colour.
    func floatingBar(ring: Color = .clear) -> some View {
        frame(minHeight: Layout.barHeight)
            .navGlass(in: .rounded(Radius.bar))
            .outline(ring, in: .rounded(Radius.bar))
            .elevation(.bar)
    }

    /// Places floating bars at the bottom of a panel, on the navigation
    /// layer's edge.
    func floatingBarInset() -> some View {
        padding(.horizontal, Layout.edge)
            .padding(.bottom, Layout.edgeVertical)
    }
}

/// A soft gradient under a floating header (or over a bottom row) so
/// scrolled content fades out instead of colliding with the glass controls.
struct EdgeFade: View {
    /// The edge the fade is solid at.
    var edge: VerticalEdge = .top
    var height: CGFloat = 120
    var color: Color = Palette.background
    /// How far in from `edge` the fade stays opaque, as a fraction of its height.
    var solid: CGFloat = 0.45

    var body: some View {
        LinearGradient(
            stops: [
                .init(color: color, location: 0),
                .init(color: color, location: solid),
                .init(color: color.opacity(0), location: 1),
            ],
            startPoint: edge == .top ? .top : .bottom, endPoint: edge == .top ? .bottom : .top
        )
        .frame(height: height)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}
