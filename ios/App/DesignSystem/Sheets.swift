import SwiftUI

// The two kinds of sheet, both the system's.
//
// - A bottom sheet (`bottomSheet`) asks for one decision over the place it
//   belongs to: as tall as what it holds, led by its status mark, closed
//   with a drag.
// - A system sheet (`appSheet`) is a place of its own with pages: full
//   height, the system's close button.

// MARK: - Bottom sheets

/// A bottom sheet's chrome: as tall as its content, the surface colour and
/// the grabber.
private struct BottomSheet<Content: View>: View {
    @ViewBuilder var content: Content
    @State private var height: CGFloat = 320

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.xl) { content }
            .padding(.horizontal, Layout.edge)
            .padding(.top, Spacing.xxl + Spacing.s)
            .padding(.bottom, Spacing.s)
            .fixedSize(horizontal: false, vertical: true)
            .onGeometryChange(for: CGFloat.self, of: \.size.height) { height = $0 }
            .frame(maxHeight: .infinity, alignment: .top)
            .appTextSizes()
            .presentationDetents([.height(height)])
            .presentationDragIndicator(.visible)
            .presentationBackground(Palette.background)
    }
}

/// A bottom sheet's opening: its status mark, large, what it is about, and
/// one quieter line when the title alone does not say enough.
struct SheetHeading: View {
    let mark: StatusMarkState
    let title: String
    var detail: String?

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.l) {
            StatusMark(state: mark, size: 30)
                .frame(width: 30, height: 30)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: Spacing.s) {
                Text(title)
                    .type(.sheetTitle)
                    .foregroundStyle(Palette.text)
                    .accessibilityAddTraits(.isHeader)
                if let detail {
                    Text(detail)
                        .type(.body)
                        .foregroundStyle(Palette.textSecondary)
                }
            }
            .fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// Labelled values, each label in a column of its own: "Repository
/// northwind/api". Values wrap, so nothing asked about is cut short. A
/// sheet's facts, and an approval card's.
struct FactRows: View {
    let facts: [(label: String, value: String, mono: Bool)]
    /// A record, not a question: one step quieter.
    var settled = false

    var body: some View {
        Grid(alignment: Alignment(horizontal: .leading, vertical: .firstTextBaseline),
             horizontalSpacing: Spacing.l, verticalSpacing: Spacing.s) {
            ForEach(facts.indices, id: \.self) { i in
                GridRow {
                    Text(facts[i].label)
                        .type(.subtitle)
                        .foregroundStyle(settled ? Palette.textTertiary : Palette.textSecondary)
                    Text(facts[i].value)
                        .type(facts[i].mono ? .mono : .callout, weight: .regular)
                        .foregroundStyle(settled ? Palette.textSecondary : Palette.textStrong)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                }
                .accessibilityElement(children: .combine)
            }
        }
    }
}

extension View {
    /// Presents a bottom sheet over this view. `dismiss` runs when it is
    /// dragged away, as well as when its own buttons close it.
    func bottomSheet<Content: View>(
        isPresented: Bool, dismiss: @escaping () -> Void, @ViewBuilder content: @escaping () -> Content
    ) -> some View {
        sheet(isPresented: Binding(get: { isPresented }, set: { if !$0 { dismiss() } })) {
            BottomSheet(content: content)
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
