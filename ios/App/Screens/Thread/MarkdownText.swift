import SwiftUI
import UIKit

/// The agent's words, set as a page is: headings, lists with their text
/// hanging past the marker, quotes, tables and code, from the blocks
/// `MarkdownBlocks` reads.
///
/// Nothing is ever loaded: images are not rendered (an image's alt text is
/// shown instead) and links go through the environment's `openURL`, which
/// the thread routes to a confirmation that shows the URL first.
///
/// A message grows twenty times a second while it streams, always at its
/// end. It is read on from there, and each block is a view of its own that
/// reads its Markdown only when its text changes, so a word that arrives
/// costs the paragraph it lands in and not the message.
struct MarkdownText: View {
    let source: String
    @State private var reading = Reading()

    /// Where the reader is in the message, which goes with its view.
    private final class Reading {
        var reader = MarkdownReader()
    }

    var body: some View {
        let blocks = reading.reader.blocks(of: source)
        VStack(alignment: .leading, spacing: 0) {
            ForEach(blocks.indices, id: \.self) { i in
                MarkdownBlock(block: blocks[i], gap: i == 0 ? 0 : Self.gap(between: blocks[i - 1], and: blocks[i]))
                    .equatable()
                    .accessibilitySortPriority(Double(-i))
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        // In the order it is written: one that arrived bit by bit was read
        // with its first paragraph after its list.
        .accessibilityElement(children: .contain)
    }

    /// A heading stands nearer to what it opens than to what it ends, and
    /// the items of a list nearer to one another than to the rest.
    private static func gap(between above: MarkdownBlocks.Block, and below: MarkdownBlocks.Block) -> CGFloat {
        switch (above, below) {
        case (.item, .item): Spacing.s
        case (.heading, _): Spacing.s
        case (_, .heading): Spacing.xl
        case (.paragraph, .item): Spacing.sm
        case (.rule, _), (_, .rule): Spacing.l
        default: Spacing.ml
        }
    }
}

private struct MarkdownBlock: View, Equatable {
    let block: MarkdownBlocks.Block
    /// The room above it.
    let gap: CGFloat

    private static let quoteBar: CGFloat = 2

    nonisolated static func == (a: MarkdownBlock, b: MarkdownBlock) -> Bool { a.block == b.block && a.gap == b.gap }

    var body: some View {
        content.padding(.top, gap)
    }

    @ViewBuilder
    private var content: some View {
        switch block {
        case .paragraph(let text):
            MarkdownLine(text)
        case .heading(let text, let level):
            MarkdownLine(text, style: level < 3 ? .headline : .body, weight: .semibold)
                .accessibilityAddTraits(.isHeader)
        case .item(let item):
            ListItem(item: item)
        case .quote(let text):
            MarkdownLine(text, color: Palette.textSecondary)
                .padding(.leading, Spacing.l)
                .overlay(alignment: .leading) {
                    Capsule().fill(Palette.fillStrong).frame(width: Self.quoteBar)
                }
        case .code(let code, let language):
            CodeBlock(code: code, language: language)
        case .table(let rows, let hasHeader):
            MarkdownTable(rows: rows, hasHeader: hasHeader)
        case .rule:
            RowDivider(inset: 0)
        }
    }
}

/// A run of text, its inline Markdown applied.
private struct MarkdownLine: View {
    let text: String
    let style: TypeStyle
    let weight: Font.Weight?
    let color: Color
    @ScaledMetric private var codeSize: CGFloat

    init(_ text: String, style: TypeStyle = .body, weight: Font.Weight? = nil, color: Color = Palette.text) {
        self.text = text
        self.style = style
        self.weight = weight
        self.color = color
        _codeSize = ScaledMetric(wrappedValue: MarkdownBlocks.codeSize(in: style), relativeTo: style.relativeTo)
    }

    var body: some View {
        Text(MarkdownBlocks.inline(text, code: .system(size: codeSize, weight: weight, design: .monospaced)))
            .type(style, weight: weight, leading: .reading)
            .foregroundStyle(color)
            .tint(Palette.text)
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
    }
}

/// An item of a list: its marker in a column of its own, so every line of
/// its text starts where the first one does.
private struct ListItem: View {
    let item: MarkdownBlocks.Item
    @ScaledMetric(relativeTo: .body) private var column: CGFloat = 20

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 0) {
            marker
                .frame(minWidth: isNumber ? column + Spacing.xs : column, alignment: .leading)
            MarkdownLine(item.text, color: isDone ? Palette.textSecondary : Palette.text)
        }
        .padding(.leading, CGFloat(min(item.depth, 3)) * column)
        .accessibilityElement(children: .combine)
    }

    private var isNumber: Bool {
        if case .number = item.marker { return true }
        return false
    }

    private var isDone: Bool { item.marker == .task(done: true) }

    @ViewBuilder
    private var marker: some View {
        switch item.marker {
        case .bullet:
            Text(item.depth == 0 ? "•" : "◦")
                .type(.body)
                .foregroundStyle(Palette.textTertiary)
        case .number(let number):
            Text(number)
                .type(.body)
                .monospacedDigit()
                .foregroundStyle(Palette.textTertiary)
        case .task(let done):
            Image(systemName: done ? "checkmark.circle.fill" : "circle")
                .icon(.small, weight: .regular)
                .foregroundStyle(done ? Palette.textSecondary : Palette.textFaint)
                .accessibilityLabel(done ? "Done" : "To do")
        }
    }
}

// MARK: - Code

/// A block of code: what to type, or what something says. It scrolls
/// sideways rather than wrapping, and copies in one tap.
private struct CodeBlock: View {
    let code: String
    let language: String?
    @State private var copies = 0

    var body: some View {
        ScrollView(.horizontal) {
            Text(code)
                .type(.mono, leading: .code)
                .foregroundStyle(Palette.textStrong)
                .textSelection(.enabled)
                .fixedSize()
                .padding(.vertical, Spacing.ml)
                .padding(.leading, Spacing.l)
                // The first line ends clear of the copy button.
                .padding(.trailing, Layout.tapTarget)
        }
        .scrollIndicators(.hidden)
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Palette.card, in: .rounded(Radius.row))
        .overlay(alignment: .topTrailing) { copy }
        .accessibilityLabel(language.map { "\($0) code" } ?? "Code")
    }

    private var copy: some View {
        Button {
            UIPasteboard.general.string = code
            copies += 1
        } label: {
            CopyGlyph(copies: copies)
                .frame(width: Layout.tapTarget, height: Layout.tapTarget)
                // The code scrolls under it.
                .background(Palette.card, in: .rounded(Radius.row))
        }
        .buttonStyle(.press(.icon))
        .sensoryFeedback(.success, trigger: copies)
        .accessibilityLabel("Copy the code")
    }
}

/// The copy glyph, a check for a moment after each copy.
struct CopyGlyph: View {
    let copies: Int
    /// How long the check stays.
    private static let stays: Duration = .seconds(1.6)
    @State private var copied = false

    var body: some View {
        Image(systemName: copied ? "checkmark" : "square.on.square")
            .icon(.small, weight: .medium)
            .foregroundStyle(copied ? Palette.text : Palette.textTertiary)
            .contentTransition(.symbolEffect(.replace))
            .task(id: copies) {
                guard copies > 0 else { return }
                copied = true
                try? await Task.sleep(for: Self.stays)
                if !Task.isCancelled { copied = false }
            }
    }
}

// MARK: - Tables

/// A table as wide as what it says, scrolled sideways past the page. A
/// long cell wraps before it makes the table too wide to follow.
private struct MarkdownTable: View {
    let rows: [[String]]
    let hasHeader: Bool
    private static let widestCell: CGFloat = 220
    @ScaledMetric(relativeTo: .callout) private var codeSize = MarkdownBlocks.codeSize(in: .callout)

    private var columns: Int { rows.map(\.count).max() ?? 0 }

    var body: some View {
        ScrollView(.horizontal) {
            Grid(alignment: .topLeading, horizontalSpacing: Spacing.xl, verticalSpacing: 0) {
                ForEach(rows.indices, id: \.self) { row in
                    if row > 0 {
                        RowDivider(inset: 0).gridCellColumns(columns).gridCellUnsizedAxes(.horizontal)
                    }
                    GridRow {
                        ForEach(0..<columns, id: \.self) { column in
                            cell(row, column)
                        }
                    }
                }
            }
        }
        .scrollIndicators(.hidden)
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
        .scrollClipDisabled()
    }

    private func cell(_ row: Int, _ column: Int) -> some View {
        let isHeader = hasHeader && row == 0
        return AtMost(width: Self.widestCell) {
            Text(MarkdownBlocks.inline(
                rows[row].indices.contains(column) ? rows[row][column] : "",
                code: .system(size: codeSize, design: .monospaced)))
                .type(.callout, weight: isHeader ? .semibold : .regular, leading: .prose)
                .foregroundStyle(isHeader || column == 0 ? Palette.text : Palette.textStrong)
                .tint(Palette.text)
                .textSelection(.enabled)
        }
        .padding(.vertical, Spacing.sm)
    }
}

/// As wide as its content asks, up to a width past which it wraps. (A
/// frame's maximum does not do this where nothing is proposed, as inside a
/// sideways scroll view.)
private struct AtMost: SwiftUI.Layout {
    let width: CGFloat

    private func proposal(for subview: LayoutSubview) -> ProposedViewSize {
        subview.sizeThatFits(.unspecified).width <= width ? .unspecified : ProposedViewSize(width: width, height: nil)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let subview = subviews.first else { return .zero }
        return subview.sizeThatFits(self.proposal(for: subview))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard let subview = subviews.first else { return }
        subview.place(at: bounds.origin, proposal: self.proposal(for: subview))
    }
}

// MARK: - Inline

extension MarkdownBlocks {
    /// Monospaced letters look larger than the text they stand in: a step
    /// smaller, they are as tall.
    static func codeSize(in style: TypeStyle) -> CGFloat { style.size * 0.91 }

    /// The text of a paragraph, its inline Markdown applied. Code is set in
    /// its own letters and nothing more: a page full of names does not
    /// become a page full of boxes.
    static func inline(_ raw: String, code: Font) -> AttributedString {
        let text = closed(raw)
        var attributed = (try? AttributedString(markdown: text, options: inlineOptions)) ?? AttributedString(text)
        for run in attributed.runs {
            if let intent = run.inlinePresentationIntent, intent.contains(.code) {
                attributed[run.range].font = code
            }
            if run.link != nil {
                attributed[run.range].underlineStyle = .single
                attributed[run.range].foregroundColor = Palette.text
            }
            if run.imageURL != nil {
                // Never load an image; its alt text stays as plain text.
                attributed[run.range].imageURL = nil
            }
        }
        return attributed
    }
}
