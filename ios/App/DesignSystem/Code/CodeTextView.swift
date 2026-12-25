import SwiftUI
import UIKit

/// The reader's text. TextKit 1, for its line fragments: the gutter numbers
/// them, and the layout manager tints a diff's rows edge to edge.
final class CodeTextView: UITextView {
    private let rows = CodeLayoutManager()

    init() {
        let storage = NSTextStorage()
        let container = NSTextContainer(size: CGSize(width: 0, height: CGFloat.greatestFiniteMagnitude))
        container.widthTracksTextView = true
        container.lineFragmentPadding = 0
        storage.addLayoutManager(rows)
        rows.delegate = rows
        rows.addTextContainer(container)
        rows.allowsNonContiguousLayout = true
        super.init(frame: .zero, textContainer: container)
        isEditable = false
        isSelectable = true
        dataDetectorTypes = []
        backgroundColor = .clear
        indicatorStyle = .white
        alwaysBounceVertical = true
        tintColor = UIColor(Palette.text)
        textDragInteraction?.isEnabled = false
        rows.tints = Dictionary(
            uniqueKeysWithValues: [CodeTone.added, .removed, .hunk].compactMap { tone in
                tone.background.map { (tone, UIColor($0).cgColor) }
            })
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    var isLive = false { didSet { if isLive != oldValue { placeCaret() } } }
    private let caret = UIView()
    /// The type its text is set in.
    private var set: UIFont?
    /// Over the newest lines until they are there.
    private let cover = UIView()

    override func layoutSubviews() {
        super.layoutSubviews()
        rows.pageWidth = bounds.width
        placeCaret()
    }

    private func placeCaret() {
        caret.isHidden = !isLive || textStorage.length == 0
        guard !caret.isHidden else { return }
        caret.backgroundColor = UIColor(Tone.agent.color)
        if caret.superview == nil { addSubview(caret) }
        let end = lastLine
        caret.frame = CGRect(x: end.maxX + 2, y: end.midY - 7.5, width: 2, height: 15)
    }

    /// Where the last line's text is.
    private var lastLine: CGRect {
        let glyph = rows.glyphIndexForCharacter(at: max(0, textStorage.length - 1))
        let line = rows.lineFragmentRect(forGlyphAt: glyph, effectiveRange: nil)
        let used = rows.lineFragmentUsedRect(forGlyphAt: glyph, effectiveRange: nil)
        return CGRect(x: used.minX, y: line.minY, width: used.width, height: line.height)
            .offsetBy(dx: textContainerInset.left, dy: textContainerInset.top)
    }

    /// New lines come out of the ground they stand on.
    private func uncover(from top: CGFloat) {
        cover.layer.removeAllAnimations()
        rows.ensureLayout(for: textContainer)
        cover.frame = CGRect(x: 0, y: top, width: bounds.width, height: max(0, lastLine.maxY - top))
        cover.backgroundColor = UIColor(Palette.pit)
        cover.alpha = 1
        addSubview(cover)
        UIView.animate(withDuration: 0.42, delay: 0, options: [.curveEaseOut, .allowUserInteraction]) {
            self.cover.alpha = 0
        }
    }

    var isAtEnd: Bool { contentSize.height + contentInset.bottom - bounds.height - contentOffset.y < 4 }

    /// Its last line at the end of what can be seen, or its first at the
    /// top while all of it can be.
    func scrollToEnd() {
        rows.ensureLayout(for: textContainer)
        layoutIfNeeded()
        contentOffset.y = max(-contentInset.top, contentSize.height + contentInset.bottom - bounds.height)
    }

    func show(_ document: CodeDocument, metrics: CodeMetrics) {
        let old = rows.document
        let top = isLive && textStorage.length > 0 && document.text.hasPrefix(old?.text ?? "") ? lastLine.maxY : nil
        // More of what a command prints comes after what is there, which
        // is neither drawn nor laid out again.
        let kept = set == metrics.font ? old.map(document.linesKept) ?? 0 : 0
        set = metrics.font
        rows.document = document
        rows.right = metrics.right
        rows.counts = document.headings.compactMapValues(metrics.counts)
        if kept > 0 {
            let start = document.lineStarts[kept]
            textStorage.replaceCharacters(
                in: NSRange(location: start, length: textStorage.length - start),
                with: metrics.attributed(document, from: kept))
            // An empty last line has the height of what would be typed there,
            // which setting all of the text takes from its end.
            typingAttributes = textStorage.attributes(at: textStorage.length - 1, effectiveRange: nil)
        } else {
            attributedText = metrics.attributed(document)
        }
        if let top { uncover(from: top) }
    }

    /// Each line that starts on screen: its number and its top, measured
    /// from the top of the view.
    func visibleLineNumbers(_ document: CodeDocument) -> [(number: Int, top: CGFloat)] {
        guard textStorage.length > 0 else { return [] }
        let origin = CGPoint(x: textContainerInset.left, y: textContainerInset.top)
        let visible = CGRect(
            x: 0, y: contentOffset.y - origin.y, width: textContainer.size.width, height: bounds.height)
        let glyphs = rows.glyphRange(forBoundingRect: visible, in: textContainer)
        let string = textStorage.string as NSString
        var out: [(Int, CGFloat)] = []
        rows.enumerateLineFragments(forGlyphRange: glyphs) { rect, _, _, range, _ in
            let character = self.rows.characterIndexForGlyph(at: range.location)
            guard character == 0 || string.character(at: character - 1) == 0x0A else { return }
            let line = document.line(at: character) - document.firstNumbered
            if line >= 0 { out.append((line + document.firstLine, rect.minY + origin.y - self.contentOffset.y)) }
        }
        return out
    }

    /// The first character on screen, to come back to after a re-layout.
    func topCharacter() -> Int? {
        guard textStorage.length > 0 else { return nil }
        let point = CGPoint(x: 0, y: max(0, contentOffset.y + adjustedContentInset.top - textContainerInset.top))
        let glyph = rows.glyphIndex(for: point, in: textContainer)
        return rows.characterIndexForGlyph(at: glyph)
    }

    /// Where lines start in the view, and at the end where the text ends.
    /// What is off the screen may not be laid out yet, and is only said to
    /// be over it or under it.
    func tops(ofLines lines: [Int], in document: CodeDocument) -> [CGFloat] {
        let visible = CGRect(
            x: 0, y: contentOffset.y - textContainerInset.top, width: textContainer.size.width, height: bounds.height)
        let shown = rows.characterRange(
            forGlyphRange: rows.glyphRange(forBoundingRect: visible, in: textContainer), actualGlyphRange: nil)
        return lines.map { line in
            let start = document.lineStarts[line]
            guard shown.contains(start) else { return start < shown.location ? -.infinity : .infinity }
            return lineTop(ofCharacter: start) - contentOffset.y
        } + [contentSize.height - contentOffset.y]
    }

    /// Brings a character's line to the top, `margin` under the bar.
    func scroll(toCharacter character: Int, margin: CGFloat = 0) {
        rows.ensureLayout(forCharacterRange: NSRange(location: 0, length: min(character + 1, textStorage.length)))
        let top = lineTop(ofCharacter: character) - margin - adjustedContentInset.top
        setContentOffset(CGPoint(x: 0, y: max(-adjustedContentInset.top, top)), animated: false)
    }

    /// How tall the text is from a character's line on, with the margins
    /// over and under it.
    func height(fromCharacter character: Int) -> CGFloat {
        rows.ensureLayout(for: textContainer)
        let end = rows.usedRect(for: textContainer).maxY + textContainerInset.top + textContainerInset.bottom
        return end - lineTop(ofCharacter: character) + textContainerInset.top
    }

    private func lineTop(ofCharacter character: Int) -> CGFloat {
        let glyph = rows.glyphIndexForCharacter(at: character)
        return rows.lineFragmentRect(forGlyphAt: glyph, effectiveRange: nil).minY + textContainerInset.top
    }
}
