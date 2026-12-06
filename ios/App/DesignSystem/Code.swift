import SwiftUI

// Monospaced reading: a file, a diff, an artifact's text. One line height,
// one inset, one set of colours for what a diff's line says.

/// What a line says, which picks its colours.
enum CodeTone: Equatable {
    case plain
    case added
    case removed
    /// A diff's "@@" line.
    case hunk
    /// A diff's file header.
    case header

    /// A unified diff's line, read from how it starts.
    init(diffLine line: some StringProtocol) {
        if line.hasPrefix("+++") || line.hasPrefix("---") || line.hasPrefix("diff --git") {
            self = .header
        } else if line.hasPrefix("+") {
            self = .added
        } else if line.hasPrefix("-") {
            self = .removed
        } else if line.hasPrefix("@@") {
            self = .hunk
        } else {
            self = .plain
        }
    }

    var foreground: Color {
        switch self {
        case .plain, .header: Palette.textStrong
        case .added: Palette.green
        case .removed: Palette.red
        case .hunk: Palette.blue
        }
    }

    var background: Color {
        switch self {
        case .plain, .header: .clear
        case .added: Palette.wash(of: Palette.green)
        case .removed: Palette.wash(of: Palette.red)
        case .hunk: Palette.wash(of: Palette.blue)
        }
    }
}

/// One line of monospaced reading. Invisible characters are escaped and a
/// very long line is cut (`DisplayText.line`). A toned line's colour spans
/// `minWidth`, the width of the scroll view it is in.
struct CodeLine: View, Equatable {
    static let height: CGFloat = 17

    let text: String
    var tone: CodeTone = .plain
    /// The line's number, shown before it.
    var number: Int?
    var minWidth: CGFloat = 0

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: Spacing.m) {
            if let number {
                Text("\(number)")
                    .foregroundStyle(Palette.textFaint)
                    .frame(minWidth: 28, alignment: .trailing)
            }
            Text(text.isEmpty ? " " : DisplayText.line(text))
                .foregroundStyle(tone.foreground)
                .fixedSize()
        }
        .type(.monoSmall, weight: tone == .header ? .semibold : .regular)
        .padding(.horizontal, Layout.pageMargin)
        .frame(minWidth: minWidth, minHeight: Self.height, alignment: .leading)
        .background(tone.background)
    }
}

/// Lines of code that scroll both ways, selectable. `content` is given the
/// visible width, for `CodeLine.minWidth`.
struct CodeScroll<Content: View>: View {
    @ViewBuilder var content: (_ width: CGFloat) -> Content
    @State private var width: CGFloat = 0

    var body: some View {
        ScrollView([.vertical, .horizontal]) {
            LazyVStack(alignment: .leading, spacing: 0) {
                content(width)
            }
            .padding(.vertical, Layout.pageMargin)
            .textSelection(.enabled)
        }
        .defaultScrollAnchor(.topLeading)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
    }
}

/// A note over lines of code: a size, "cut at 1 MB".
struct CodeNote: View {
    let text: String
    var color: Color = Palette.textTertiary

    init(_ text: String, color: Color = Palette.textTertiary) {
        self.text = text
        self.color = color
    }

    var body: some View {
        Text(text)
            .type(.caption)
            .foregroundStyle(color)
            .padding(.horizontal, Layout.pageMargin)
            .padding(.bottom, Spacing.s)
    }
}
