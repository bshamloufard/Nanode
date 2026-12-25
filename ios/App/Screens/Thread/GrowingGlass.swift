import SwiftUI

/// The glass on its way from the header to the panel, its line with it.
/// Everything follows `open`, so it can be turned round anywhere.
struct GrowingGlass<Content: View, Title: View>: View, Animatable {
    var open: CGFloat
    var height: CGFloat
    let capHeight: CGFloat
    let isOpen: Bool
    let room: CGFloat
    let cap: HeaderCap
    let hint: String
    let tap: () -> Void
    @ViewBuilder let content: Content
    @ViewBuilder let title: Title

    var animatableData: AnimatablePair<CGFloat, CGFloat> {
        get { AnimatablePair(open, height) }
        set { (open, height) = (newValue.first, newValue.second) }
    }

    /// From the screen's edge to the glass, closed and open.
    private static var closed: CGFloat { Layout.edge + Layout.tapTarget + Spacing.s }
    private static var opened: CGFloat { Spacing.sm }
    /// Open: its corners, how far in its line stands from the top, and how
    /// much nearer the glass itself comes to it.
    private static var openCorner: CGFloat { 36 }
    private static var openLineTop: CGFloat { 20 }
    private static var openLift: CGFloat { 5 }
    /// How soft the panel's words and the header's are as they change over.
    private static var panelBlur: CGFloat { 9 }
    private static var titleBlur: CGFloat { 6 }

    var body: some View {
        let inset = CGFloat.mix(Self.closed, Self.opened, open)
        let width = max(0, room - 2 * inset), full = max(0, room - 2 * Self.opened)
        let line = CGFloat.mix(LineSize.header.box.width, LineSize.panel.box.width, open)
        let shape = RoundedRectangle(cornerRadius: .mix(capHeight / 2, Self.openCorner, open), style: .continuous)
        ZStack(alignment: .topLeading) {
            if isOpen || open > 0.02 {
                ScrollView { content }
                    .scrollBounceBehavior(.basedOnSize)
                    .scrollIndicators(.hidden)
                    .frame(width: full, height: height)
                    .soft(1 - open.ramp(0.42, 0.95), blur: Self.panelBlur)
                    .offset(x: (width - full) / 2)
                    .allowsHitTesting(isOpen)
            }
            Button(action: tap) {
                title
                    .padding(.leading, Spacing.s + LineSize.header.box.width + Spacing.s)
                    .padding(.trailing, Spacing.l)
                    .frame(width: max(0, room - 2 * Self.closed), height: capHeight, alignment: .leading)
                    .contentShape(.rect)
            }
            .buttonStyle(.press())
            .soft(open.ramp(0, 0.4), blur: Self.titleBlur)
            .allowsHitTesting(!isOpen)
            // It stays for VoiceOver, to close the panel with.
            .accessibilityHint(hint)
            StatusMark(state: cap.mark, size: .panel, width: line, helpers: cap.helpers, owner: cap.threadID)
                .offset(
                    x: .mix(Spacing.s, (width - line) / 2, open),
                    y: .mix((capHeight - LineSize.header.box.height) / 2, Self.openLineTop, open)
                )
                .allowsHitTesting(false)
        }
        .frame(width: width, height: .mix(capHeight, height, open), alignment: .topLeading)
        .clipShape(shape)
        .navGlass(in: shape, interactive: !isOpen)
        .offset(y: .mix(Layout.edgeVertical, Layout.edgeVertical - Self.openLift, open))
    }
}
