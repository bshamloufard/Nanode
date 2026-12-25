import SwiftUI

/// Something that opens and closes in place, uncovered from its top as what
/// is below makes way: as tall as `share` of what it holds. Closed it holds
/// nothing, unless it is to be `ready`.
struct Unfold<Content: View>: View {
    let share: CGFloat
    var ready = false
    /// The room above, which opens with it.
    var gap: CGFloat = 0
    /// Told how tall it is when it is open.
    var measured: (CGFloat) -> Void = { _ in }
    @ViewBuilder let content: Content

    /// How much of the edge that uncovers it is still soft.
    private static var edge: CGFloat { 34 }

    var body: some View {
        UnfoldLayout(share: share, gap: gap) {
            if share > 0 || ready {
                content
                    .onGeometryChange(for: CGFloat.self, of: \.size.height, action: measured)
                    // Not on the whole: hidden with nothing in it, it is a
                    // stop without a name for VoiceOver.
                    .accessibilityHidden(share < 0.5)
            }
        }
        .overlay(alignment: .bottom) {
            // The page is one flat colour, so its edge can be drawn over
            // the words. A mask would have them drawn twice.
            if share > 0, share < 1 {
                LinearGradient(
                    colors: [Palette.background.opacity(0), Palette.background], startPoint: .top, endPoint: .bottom
                )
                .frame(height: Self.edge * min(1, 4 * (1 - share)))
                .allowsHitTesting(false)
            }
        }
        .clipShape(Shown(isWhole: share >= 1))
        .allowsHitTesting(share > 0.5)
    }
}

/// What is inside its bounds, and what it draws outside them once it is open.
private nonisolated struct Shown: Shape {
    let isWhole: Bool

    func path(in rect: CGRect) -> Path {
        Path(isWhole ? rect.insetBy(dx: -100, dy: -100) : rect.insetBy(dx: -100, dy: 0))
    }
}

private struct UnfoldLayout: SwiftUI.Layout {
    var share: CGFloat
    var gap: CGFloat

    var animatableData: AnimatablePair<CGFloat, CGFloat> {
        get { AnimatablePair(share, gap) }
        set { (share, gap) = (newValue.first, newValue.second) }
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let whole = subviews.first?.sizeThatFits(ProposedViewSize(width: proposal.width, height: nil)) ?? .zero
        return CGSize(width: proposal.width ?? whole.width, height: gap + whole.height * share)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        for content in subviews {
            content.place(
                at: CGPoint(x: bounds.minX, y: bounds.minY + gap),
                proposal: ProposedViewSize(width: bounds.width, height: nil))
        }
    }
}
