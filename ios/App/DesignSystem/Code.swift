import SwiftUI

// Monospaced reading: a file, a diff, an artifact's text. One line height,
// one inset, one set of colours for what a diff's line says.
//
// A diff is the one place a surface takes a hue: a run of added or removed
// lines sits on a solid dark tint, because there the tint is the data. The
// code on it stays grey, so it reads as code; the sign before it is the
// mark.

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
        case .plain, .added, .removed: Palette.textStrong
        case .header: Palette.text
        case .hunk: Palette.textTertiary
        }
    }

    /// The colour of the line's sign ("+", "-"), where it has one.
    fileprivate var sign: Color? {
        switch self {
        case .added: Tone.done.color
        case .removed: Tone.failed.color
        case .plain, .hunk, .header: nil
        }
    }

    var background: Color {
        switch self {
        case .plain, .header: .clear
        case .added: Palette.rowAdded
        case .removed: Palette.rowRemoved
        case .hunk: Palette.card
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
            line.fixedSize()
        }
        .type(.monoSmall, weight: tone == .header ? .semibold : .regular)
        .padding(.horizontal, Layout.pageMargin)
        .frame(minWidth: minWidth, minHeight: Self.height, alignment: .leading)
        .background(tone.background)
    }

    /// The line, with its sign in the tone's colour and the rest in grey.
    private var line: Text {
        let shown = text.isEmpty ? " " : DisplayText.line(text)
        guard let sign = tone.sign, let first = shown.first else {
            return Text(shown).foregroundStyle(tone.foreground)
        }
        let mark = Text(String(first)).foregroundStyle(sign)
        let rest = Text(String(shown.dropFirst())).foregroundStyle(tone.foreground)
        return Text("\(mark)\(rest)")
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

/// A note over lines of code: a size, "cut at 1 MB". A `flag` marks it as
/// a warning (`flagged`).
struct CodeNote: View {
    let text: String
    var flag: Tone?

    init(_ text: String, flag: Tone? = nil) {
        self.text = text
        self.flag = flag
    }

    var body: some View {
        Text(text)
            .flagged(flag)
            .type(.caption)
            .foregroundStyle(flag == nil ? Palette.textTertiary : Palette.textSecondary)
            .padding(.horizontal, Layout.pageMargin)
            .padding(.bottom, Spacing.s)
    }
}
