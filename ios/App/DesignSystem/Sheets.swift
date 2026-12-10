import SwiftUI

// The two kinds of sheet.
//
// - A bottom sheet (`bottomSheet`) asks for a decision over the place it
//   belongs to: glass, with a grabber, dragged or tapped away.
// - A system sheet (`appSheet`) is a place of its own with pages: full
//   height, the surface colour, the system's close button.

// MARK: - Bottom sheets

/// A bottom sheet's chrome: the grabber, the glass, the padding and the
/// drag that dismisses it.
struct BottomSheet<Content: View>: View {
    let dismiss: () -> Void
    @ViewBuilder var content: Content
    @State private var dragY: CGFloat = 0

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.l) {
            Capsule()
                .fill(Palette.fillStrong)
                .frame(width: 38, height: 5)
                .frame(maxWidth: .infinity)
                .accessibilityHidden(true)
            content
        }
        .padding(.horizontal, Layout.cardPadding)
        .padding(.top, Spacing.m)
        .padding(.bottom, Spacing.xxl)
        // Darker than plain glass: a sheet carries reading, not just
        // controls. The tint is a grey; a sheet takes no state's hue.
        .navGlass(in: .rounded(Radius.sheet), tint: Palette.sheetTint)
        .elevation(.sheet)
        .offset(y: max(0, dragY))
        .gesture(
            DragGesture(minimumDistance: 8)
                .onChanged { dragY = $0.translation.height }
                .onEnded { value in
                    if value.translation.height > 120 || value.predictedEndTranslation.height > 260 {
                        dismiss()
                    }
                    withAnimation(Motion.arrive()) { dragY = 0 }
                }
        )
        .accessibilityAddTraits(.isModal)
        .accessibilityAction(.escape, dismiss)
    }
}

/// A bottom sheet's opening lines: what is being asked (a mark in the
/// asking state's colour, and its words), then the title.
struct SheetHeading<Title: View>: View {
    let status: StatusLabel
    @ViewBuilder var title: Title

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            status
            title
        }
        .padding(.horizontal, Spacing.xs)
    }
}

extension View {
    /// Presents a bottom sheet over this view, with the scrim behind it.
    /// The caller animates `isPresented` (`Motion.arrive` in,
    /// `Motion.dismiss` out), so the sheet and whatever else changes with
    /// it move together.
    func bottomSheet<Content: View>(
        isPresented: Bool, dismiss: @escaping () -> Void, @ViewBuilder content: @escaping () -> Content
    ) -> some View {
        overlay {
            ZStack(alignment: .bottom) {
                if isPresented {
                    Palette.scrim
                        .ignoresSafeArea()
                        .onTapGesture(perform: dismiss)
                        .transition(.opacity)
                        .accessibilityLabel("Close")
                        .accessibilityAddTraits(.isButton)
                    BottomSheet(dismiss: dismiss, content: content)
                        .padding(.horizontal, Layout.sheetInset)
                        .padding(.bottom, Layout.sheetInset)
                        .transition(.move(edge: .bottom).combined(with: .offset(y: 40)))
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
            .ignoresSafeArea(edges: .bottom)
        }
    }

    // MARK: - System sheets

    /// A system sheet's presentation: full height, the grabber, the
    /// surface colour, the app's text sizes.
    func appSheet() -> some View {
        appTextSizes()
            .presentationDetents([.large])
            .presentationDragIndicator(.visible)
            .presentationBackground(Palette.background)
    }

    /// The margins of a page's content inside a system sheet.
    func pageContent() -> some View {
        padding(.horizontal, Layout.pageMargin)
            .padding(.top, Spacing.s)
            .padding(.bottom, Spacing.xxl + Spacing.m)
    }
}
