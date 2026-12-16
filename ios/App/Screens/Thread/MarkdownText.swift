import SwiftUI

/// Renders the agent's Markdown safely: inline Markdown through
/// `AttributedString` (bold, italics, code, links), fenced code blocks as
/// monospaced wells, headings as bold lines and list markers as bullets.
///
/// Nothing is ever loaded: images are not rendered (an image's alt text is
/// shown instead) and links go through the environment's `openURL`, which
/// the thread routes to a confirmation that shows the URL first.
///
/// A message grows twenty times a second while it streams, always at its
/// end. Each block is a view of its own that reads its Markdown only when
/// its text changes, so a word that arrives costs the paragraph it lands
/// in and not the message.
struct MarkdownText: View {
    let source: String

    var body: some View {
        let blocks = MarkdownBlocks.split(source)
        VStack(alignment: .leading, spacing: Spacing.m) {
            ForEach(blocks.indices, id: \.self) { i in
                MarkdownBlock(block: blocks[i]).equatable()
            }
        }
    }
}

private struct MarkdownBlock: View, Equatable {
    let block: MarkdownBlocks.Block

    nonisolated static func == (a: MarkdownBlock, b: MarkdownBlock) -> Bool { a.block == b.block }

    var body: some View {
        switch block {
        case .text(let markdown):
            Text(MarkdownBlocks.inline(markdown))
                .type(.body)
                .lineSpacing(5)
                .foregroundStyle(Palette.text)
                .tint(Palette.text)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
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

nonisolated enum MarkdownBlocks {
    enum Block: Equatable {
        /// A paragraph, still as Markdown: see ``inline(_:)``.
        case text(String)
        case code(String)
    }

    /// The message's paragraphs and code blocks, their text not yet read.
    static func split(_ source: String) -> [Block] {
        var blocks: [Block] = []
        var paragraph: [String] = []
        var code: [String]?

        func flushParagraph() {
            let text = paragraph.joined(separator: "\n").trimmingCharacters(in: .newlines)
            paragraph.removeAll()
            guard !text.isEmpty else { return }
            blocks.append(.text(text))
        }

        for rawLine in source.split(separator: "\n", omittingEmptySubsequences: false) {
            let line = String(rawLine)
            if line.trimmingCharacters(in: .whitespaces).hasPrefix("```") {
                if let open = code {
                    blocks.append(.code(open.joined(separator: "\n")))
                    code = nil
                } else {
                    flushParagraph()
                    code = []
                }
                continue
            }
            if code != nil {
                code?.append(line)
            } else if line.trimmingCharacters(in: .whitespaces).isEmpty {
                flushParagraph()
            } else {
                paragraph.append(rewrite(line))
            }
        }
        if let open = code {
            // A fence still streaming: show what has arrived.
            blocks.append(.code(open.joined(separator: "\n")))
        }
        flushParagraph()
        return blocks
    }

    /// Block syntax that inline parsing leaves alone: headings become bold
    /// lines, list markers become bullets, quotes lose their marker.
    private static func rewrite(_ line: String) -> String {
        let trimmed = line.drop { $0 == " " }
        let indent = String(repeating: " ", count: line.count - trimmed.count)
        if let hashes = trimmed.firstIndex(where: { $0 != "#" }), hashes != trimmed.startIndex,
           trimmed.distance(from: trimmed.startIndex, to: hashes) <= 6, trimmed[hashes] == " " {
            let title = trimmed[hashes...].trimmingCharacters(in: .whitespaces)
            return "**\(title)**"
        }
        if trimmed.hasPrefix("- ") || trimmed.hasPrefix("* ") || trimmed.hasPrefix("+ ") {
            return indent + "•  " + trimmed.dropFirst(2)
        }
        if trimmed.hasPrefix("> ") {
            return indent + trimmed.dropFirst(2)
        }
        return line
    }

    /// The words of some Markdown without its markers, for a preview of a
    /// line or two where a code span's backticks would only be noise.
    static func words(_ raw: String) -> String {
        let lines = raw.split(separator: "\n", omittingEmptySubsequences: true).map { rewrite(String($0)) }
        return String(inline(lines.joined(separator: "\n")).characters)
    }

    /// The text of a paragraph, its inline Markdown applied.
    static func inline(_ raw: String) -> AttributedString {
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
                attributed[run.range].font = .system(size: 14.5, design: .monospaced)
                attributed[run.range].backgroundColor = Palette.fillQuiet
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
