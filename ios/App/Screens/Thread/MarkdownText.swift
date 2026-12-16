import SwiftUI

/// Renders the agent's Markdown safely: inline Markdown through
/// `AttributedString` (bold, italics, code, links), fenced code blocks as
/// monospaced wells, headings as bold lines and list markers as bullets.
///
/// Nothing is ever loaded: images are not rendered (an image's alt text is
/// shown instead) and links go through the environment's `openURL`, which
/// the thread routes to a confirmation that shows the URL first.
struct MarkdownText: View {
    let source: String
    var secondary = false

    var body: some View {
        let blocks = MarkdownLayout.parse(source)
        VStack(alignment: .leading, spacing: secondary ? Spacing.s : Spacing.l) {
            ForEach(blocks.indices, id: \.self) { i in
                switch blocks[i] {
                case .paragraph(let text):
                    Text(MarkdownBlocks.inline(text))
                        .type(secondary ? .callout : .body, weight: .regular)
                        .lineSpacing(secondary ? 3 : 5)
                        .foregroundStyle(secondary ? Palette.textSecondary : Palette.text)
                        .fixedSize(horizontal: false, vertical: true)
                case .heading(let title):
                    Text(MarkdownBlocks.inline(title))
                        .type(.headline, weight: .semibold)
                        .foregroundStyle(Palette.text)
                        .accessibilityAddTraits(.isHeader)
                case .list(let items):
                    list(items)
                case .code(let code):
                    ScrollView(.horizontal) {
                        Text(code)
                            .type(.mono)
                            .foregroundStyle(Palette.textStrong)
                            .textSelection(.enabled)
                            .fixedSize()
                            .padding(Spacing.m)
                    }
                    .scrollIndicators(.hidden)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Palette.card, in: .rounded(Radius.inset))
                }
            }
        }
        .tint(Palette.text)
        .textSelection(.enabled)
    }

    @ViewBuilder private func list(_ items: [String]) -> some View {
        if items.allSatisfy({ MarkdownLayout.fileExtension($0) != nil }) {
            VStack(alignment: .leading, spacing: Spacing.m) {
                ForEach(items.indices, id: \.self) { index in
                    if index > 0 {
                        Rectangle().fill(Palette.hairline).frame(height: 1).padding(.leading, WorkLayout.inset)
                    }
                    HStack(alignment: .top, spacing: Spacing.s) {
                        WorkGlyph(name: "doc")
                        Text(MarkdownBlocks.inline(items[index], file: true))
                            .type(.callout, weight: .regular)
                            .lineSpacing(3)
                            .foregroundStyle(Palette.textStrong)
                            .fixedSize(horizontal: false, vertical: true)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
            }
            .card(padding: Spacing.l)
        } else {
            VStack(alignment: .leading, spacing: Spacing.s) {
                ForEach(items.indices, id: \.self) { index in
                    HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
                        Text("•").foregroundStyle(Palette.textTertiary)
                        Text(MarkdownBlocks.inline(items[index])).lineSpacing(4)
                            .foregroundStyle(secondary ? Palette.textSecondary : Palette.text)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .type(secondary ? .callout : .body, weight: .regular)
                }
            }
        }
    }
}

nonisolated enum MarkdownBlocks {
    /// The words of some Markdown without its markers, for a preview of a
    /// line or two where a code span's backticks would only be noise.
    static func words(_ raw: String) -> String {
        let lines = raw.split(separator: "\n").map { raw -> String in
            let line = raw.trimmingCharacters(in: .whitespaces)
            if MarkdownLayout.isBullet(line) { return "• " + line.dropFirst(2) }
            if line.hasPrefix("> ") { return String(line.dropFirst(2)) }
            return MarkdownLayout.heading(line) ?? line
        }
        return String(inline(lines.joined(separator: "\n")).characters)
    }

    static func inline(_ raw: String, file: Bool = false) -> AttributedString {
        // While text streams, close an unfinished ** or ` so the markers
        // never flash as literal characters.
        var text = raw
        if raw.components(separatedBy: "**").count % 2 == 0 { text += "**" }
        if raw.filter({ $0 == "`" }).count % 2 == 1 { text += "`" }
        let options = AttributedString.MarkdownParsingOptions(
            allowsExtendedAttributes: false,
            interpretedSyntax: .inlineOnlyPreservingWhitespace,
            failurePolicy: .returnPartiallyParsedIfPossible
        )
        var attributed = (try? AttributedString(markdown: text, options: options)) ?? AttributedString(text)
        for run in attributed.runs {
            if let intent = run.inlinePresentationIntent, intent.contains(.code) {
                if file && run.range.lowerBound == attributed.startIndex {
                    attributed[run.range].font = .system(.callout, weight: .medium)
                    attributed[run.range].foregroundColor = Palette.text
                } else {
                    attributed[run.range].font = .system(.footnote, design: .monospaced)
                    attributed[run.range].foregroundColor = Palette.textStrong
                }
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
        // Avoid leaving a lone slash or URL scheme at the end of a line.
        // Keep the original destination and leave named links in the prose.
        for run in attributed.runs.reversed() {
            let label = attributed[run.range].characters
            let path = run.inlinePresentationIntent?.contains(.code) == true && label.first == "/"
            let literalURL = run.link.map { label.elementsEqual($0.absoluteString) } ?? false
            guard (path || literalURL), label.count >= 24 else { continue }
            let start = run.range.lowerBound
            let prefix = attributed.characters[..<start].suffix(24)
            if prefix.count == 24, !prefix.contains("\n"), prefix.last == " " {
                let space = attributed.characters.index(before: start)
                attributed.replaceSubrange(space..<start, with: AttributedString("\n"))
            }
        }
        return attributed
    }
}
