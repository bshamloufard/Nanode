import SwiftUI

/// Labelled values, each label in a column of its own: "Repository
/// northwind/api". Values wrap, so nothing asked about is cut short. A
/// sheet's facts, and a question's.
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
