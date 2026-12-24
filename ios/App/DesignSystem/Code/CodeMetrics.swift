import SwiftUI
import UIKit

/// The reader's type, scaled with Dynamic Type, on a line about one and a
/// half times its height, as long code reads best. Behind a row the code
/// starts where the row's name does, and a number or a sign stands in the
/// middle under its symbol.
struct CodeMetrics {
    let look: CodeLook
    let font: UIFont
    let lineHeight: CGFloat
    /// One column.
    let advance: CGFloat
    /// How far a line's glyphs sit above the bottom of the taller line.
    let baselineLift: CGFloat
    private let scale: UIFontMetrics
    private let traits: UITraitCollection
    /// The widest an unwrapped page gets; a longer line (a minified file)
    /// wraps there, so the page stays small enough to draw.
    static let widestPage: CGFloat = 4096

    init(_ look: CodeLook, traits: UITraitCollection) {
        self.look = look
        self.traits = traits
        scale = UIFontMetrics(forTextStyle: .footnote)
        let base = UIFont.monospacedSystemFont(ofSize: look == .page ? 13 : 12, weight: .regular)
        font = scale.scaledFont(for: base, compatibleWith: traits)
        lineHeight = look == .page ? (font.lineHeight * 1.45).rounded() : (21 * font.pointSize / 12).rounded()
        advance = ("0" as NSString).size(withAttributes: [.font: font]).width
        baselineLift = ((lineHeight - font.lineHeight) / 2).rounded()
    }

    var right: CGFloat { look == .page ? Layout.pageMargin : Layout.machineTrailing }
    /// Where a sign stands, and how far the code is from there.
    private var signX: CGFloat { look == .page ? Layout.pageMargin : 39 - advance / 2 }
    private var signGap: CGFloat { look == .page ? 2 * advance : Self.codeX - signX }
    static let codeX = CodeBehind.textX

    func inset(_ document: CodeDocument) -> UIEdgeInsets {
        let left = document.numbered ? gutterWidth(lastLine: document.lastLine) : signX
        return UIEdgeInsets(top: look == .page ? Spacing.m : 2, left: left, bottom: Spacing.xl, right: right)
    }

    /// The page margin, the widest number, and the gap before the code.
    func gutterWidth(lastLine: Int) -> CGFloat {
        if look == .behind { return Self.codeX }
        let digits = max(2, String(lastLine).count)
        return Layout.pageMargin + CGFloat(digits) * advance + Spacing.m
    }

    /// Where a number starts: at the right of the gutter, or in the middle
    /// under the row's symbol.
    func numberX(width: CGFloat, in gutter: CGFloat) -> CGFloat {
        look == .page ? gutter - Spacing.m - width : max(Spacing.xs, 39 - width / 2)
    }

    var numberAttributes: [NSAttributedString.Key: Any] {
        [.font: look == .page ? font : font.withSize(font.pointSize - 1), .foregroundColor: UIColor(Palette.textFaint)]
    }

    // MARK: A file's name

    private func plain(_ size: CGFloat, _ weight: UIFont.Weight) -> UIFont {
        scale.scaledFont(for: .systemFont(ofSize: size, weight: weight), compatibleWith: traits)
    }
    private var nameFont: UIFont { plain(look == .page ? 15 : 14, look == .page ? .semibold : .medium) }
    /// The room under the name, inside its line.
    nonisolated static let headingLift: CGFloat = 8

    func counts(_ heading: CodeHeading) -> NSAttributedString? {
        guard heading.added + heading.removed > 0 else { return nil }
        func count(_ text: String, _ color: Color) -> NSAttributedString {
            NSAttributedString(string: text, attributes: [.font: plain(13, .regular), .foregroundColor: UIColor(color)])
        }
        let out = NSMutableAttributedString(attributedString: count("+\(heading.added) ", Tone.done.color))
        out.append(count("−\(heading.removed)", Tone.failed.color))
        return out
    }

    /// The name's line is higher, and clear of the numbers and the signs.
    private func addHeading(_ heading: CodeHeading, at location: Int, numbered: Bool, to out: NSMutableAttributedString) {
        let line = NSRange(location: location, length: heading.text.utf16.count)
        let style = NSMutableParagraphStyle()
        (style.minimumLineHeight, style.maximumLineHeight) = (nameFont.lineHeight + 14, nameFont.lineHeight + 14)
        let indent = numbered || look == .page ? 0 : signGap
        (style.firstLineHeadIndent, style.headIndent) = (indent, indent)
        // Its end is for the counts.
        style.tailIndent = -84
        style.lineBreakMode = .byTruncatingTail
        out.addAttributes([
            .font: plain(12, .regular), .foregroundColor: UIColor(Palette.textTertiary), .paragraphStyle: style,
            .baselineOffset: Self.headingLift,
        ], range: line)
        out.addAttributes([.font: nameFont, .foregroundColor: UIColor(Palette.text)],
                          range: NSRange(location: location, length: heading.name.utf16.count))
    }

    func attributed(_ document: CodeDocument) -> NSAttributedString {
        let out = NSMutableAttributedString(string: document.text, attributes: [
            .font: font,
            .foregroundColor: UIColor(CodePalette.plain),
            .baselineOffset: baselineLift,
        ])
        let length = out.length
        // Each run of lines with one indentation shares a paragraph style:
        // a wrapped line continues two columns in from its own code.
        var styles: [Int: NSParagraphStyle] = [:]
        // A diff's lines and a command's all make room for a sign.
        let isSigned = !document.numbered && !document.tones.isEmpty
        // What a command printed has none, and starts in line with it.
        let isPrinted = document.tones.contains(.output)
        func style(_ indent: Int, printed: Bool) -> NSParagraphStyle {
            let key = printed ? -1 - indent : indent
            if let s = styles[key] { return s }
            let s = NSMutableParagraphStyle()
            s.minimumLineHeight = lineHeight
            s.maximumLineHeight = lineHeight
            s.headIndent = CGFloat(indent + 2) * advance + (isSigned ? signGap - 2 * advance : 0)
            if printed { s.firstLineHeadIndent = signGap }
            s.defaultTabInterval = 4 * advance
            s.tabStops = []
            styles[key] = s
            return s
        }
        var runStart = 0
        for line in 0..<document.lineCount {
            let isLast = line == document.lineCount - 1
            let printed = isPrinted && document.tone(ofLine: runStart) == .output
            if !isLast, document.indents[line + 1] == document.indents[runStart],
               !isPrinted || (document.tone(ofLine: line + 1) == .output) == printed { continue }
            let from = document.lineStarts[runStart]
            let to = isLast ? length : document.lineStarts[line + 1]
            out.addAttribute(.paragraphStyle, value: style(document.indents[runStart], printed: printed), range: NSRange(location: from, length: to - from))
            runStart = line + 1
        }
        for span in document.spans where span.location + span.length <= length {
            out.addAttribute(.foregroundColor, value: UIColor(CodePalette.color(span.kind)),
                             range: NSRange(location: span.location, length: span.length))
        }
        if !document.tones.isEmpty {
            for (line, tone) in document.tones.enumerated() where tone != .plain {
                let from = document.lineStarts[line]
                let to = line + 1 < document.lineCount ? document.lineStarts[line + 1] - 1 : length
                guard to > from else { continue }
                out.addAttribute(.foregroundColor, value: UIColor(tone.foreground), range: NSRange(location: from, length: to - from))
                let first = NSRange(location: from, length: 1)
                // Its second column is drawn, not written: what is copied
                // is what git wrote.
                if tone.isSigned { out.addAttribute(.kern, value: signGap - advance, range: first) }
                if let sign = tone.sign { out.addAttribute(.foregroundColor, value: UIColor(sign), range: first) }
            }
        }
        for ink in document.inks where ink.location + ink.length <= length && TerminalPalette.ansi.indices.contains(ink.color) {
            out.addAttribute(.foregroundColor, value: UIColor(TerminalPalette.ansi[ink.color]),
                             range: NSRange(location: ink.location, length: ink.length))
        }
        for (line, heading) in document.headings {
            addHeading(heading, at: document.lineStarts[line], numbered: document.numbered, to: out)
        }
        return out
    }
}
