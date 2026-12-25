import SwiftUI

extension View {
    /// Text that shows its first lines until it is open, and opens and
    /// closes like a blind. `hidesMore` hears whether there is more to it.
    @ViewBuilder
    func folded(to lines: Int?, isOpen: Bool, hidesMore: @escaping (Bool) -> Void = { _ in }) -> some View {
        if let lines {
            modifier(Fold(lines: lines, isOpen: isOpen, hidesMore: hidesMore))
        } else {
            self
        }
    }
}

/// The text twice in one place, cut and whole, one of them to be seen: a
/// text that is cut somewhere else sends the letters of its last line over
/// to where they stand next.
private struct Fold: ViewModifier {
    let lines: Int
    let isOpen: Bool
    let hidesMore: (Bool) -> Void
    @State private var cut: CGFloat = 0
    @State private var whole: CGFloat = 0

    func body(content: Content) -> some View {
        FoldLayout(isOpen: isOpen) {
            content
                .lineLimit(lines)
                .onGeometryChange(for: CGFloat.self, of: \.size.height) { cut = $0 }
                .modifier(FoldSide(openness: isOpen ? 1 : 0, isCut: true))
            content
                .fixedSize(horizontal: false, vertical: true)
                .onGeometryChange(for: CGFloat.self, of: \.size.height) { whole = $0 }
                .modifier(FoldSide(openness: isOpen ? 1 : 0, isCut: false))
        }
        .clipped()
        .onChange(of: whole > cut + 1) { _, more in hidesMore(more) }
    }
}

/// The cut text shows only once the blind is all the way down: until then
/// it is the whole one that is being covered.
private struct FoldSide: ViewModifier, Animatable {
    /// 0 folded, 1 open.
    var openness: CGFloat
    let isCut: Bool

    var animatableData: CGFloat {
        get { openness }
        set { openness = newValue }
    }

    func body(content: Content) -> some View {
        let shows = (openness <= 0) == isCut
        content
            .opacity(shows ? 1 : 0)
            .animation(nil, value: shows)
            .accessibilityHidden(!shows)
    }
}

/// As tall as the text that shows, and as wide as the wider of the two:
/// nothing reflows as it opens.
private struct FoldLayout: SwiftUI.Layout {
    let isOpen: Bool

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let cut = subviews[0].sizeThatFits(proposal), whole = subviews[1].sizeThatFits(proposal)
        return CGSize(width: max(cut.width, whole.width), height: isOpen ? whole.height : cut.height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        for text in subviews {
            text.place(at: bounds.origin, proposal: ProposedViewSize(width: bounds.width, height: nil))
        }
    }
}

/// Room that opens and closes like a blind: what comes into it is uncovered
/// from the top as what is below makes way, and what leaves is covered.
struct Blind<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 0) { content }
            .frame(maxWidth: .infinity, alignment: .leading)
            .clipped()
    }
}

/// A quiet line that opens what is under it: a prompt, a helper's task. Its
/// chevron says which way it goes; its words stay.
struct DisclosureButton: View {
    let title: String
    let expanded: Bool
    let action: () -> Void
    @Environment(\.isEnabled) private var isEnabled

    init(_ title: String, expanded: Bool, action: @escaping () -> Void) {
        self.title = title
        self.expanded = expanded
        self.action = action
    }

    var body: some View {
        Button(action: action) {
            HStack(spacing: Spacing.xs) {
                Text(title)
                // With nothing to disclose it is a label: no chevron, and
                // it stays as readable as it was.
                if isEnabled {
                    Image(systemName: "chevron.right")
                        .icon(.micro)
                        .rotationEffect(.degrees(expanded ? 90 : 0))
                }
            }
            .type(.label)
            .foregroundStyle(Palette.textTertiary)
            .frame(minHeight: Layout.tapTarget)
        }
        .buttonStyle(.press(dimsWhenDisabled: false))
    }
}
