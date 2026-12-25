import SwiftUI
import UIKit

/// Draws a diff's row tints across the whole page, not only under the text.
/// TextKit calls it on the main thread, where the text view sets it.
nonisolated final class CodeLayoutManager: NSLayoutManager, NSLayoutManagerDelegate {
    nonisolated(unsafe) var document: CodeDocument? {
        didSet { hasTints = document?.tones.contains { tints[$0] != nil } ?? false }
    }
    /// Whether any row of it is tinted, for what is asked with every draw.
    nonisolated(unsafe) private var hasTints = false
    /// Each tone's row tint.
    nonisolated(unsafe) var tints: [CodeTone: CGColor] = [:]
    /// How wide a row is drawn: the page, or the screen when it is wider.
    nonisolated(unsafe) var pageWidth: CGFloat = 0
    /// What changed in a file, by its name's line, and how far that ends
    /// from the page's right edge.
    nonisolated(unsafe) var counts: [Int: NSAttributedString] = [:]
    nonisolated(unsafe) var right: CGFloat = 0

    /// What changed in a file, at the far end of its name's line.
    override func drawGlyphs(forGlyphRange glyphsToShow: NSRange, at origin: CGPoint) {
        super.drawGlyphs(forGlyphRange: glyphsToShow, at: origin)
        guard let document, !counts.isEmpty else { return }
        enumerateLineFragments(forGlyphRange: glyphsToShow) { rect, _, _, range, _ in
            let character = self.characterIndexForGlyph(at: range.location), line = document.line(at: character)
            guard document.lineStarts[line] == character, let counts = self.counts[line] else { return }
            let size = counts.size()
            counts.draw(
                at: CGPoint(
                    x: self.pageWidth - self.right - size.width,
                    y: origin.y + rect.maxY - CodeMetrics.headingLift - size.height))
        }
    }

    override func drawBackground(forGlyphRange glyphsToShow: NSRange, at origin: CGPoint) {
        super.drawBackground(forGlyphRange: glyphsToShow, at: origin)
        guard let document, hasTints, let context = UIGraphicsGetCurrentContext() else { return }
        let width = pageWidth
        enumerateLineFragments(forGlyphRange: glyphsToShow) { rect, _, _, range, _ in
            let line = document.line(at: self.characterIndexForGlyph(at: range.location))
            guard let color = self.tints[document.tone(ofLine: line)] else { return }
            context.setFillColor(color)
            context.fill(CGRect(x: 0, y: origin.y + rect.minY, width: width, height: rect.height))
        }
    }

    /// A wrapped line never breaks inside its indentation, which would
    /// leave its number on a row of spaces: a long first word breaks
    /// within itself instead.
    func layoutManager(_ layoutManager: NSLayoutManager, shouldBreakLineByWordBeforeCharacterAt charIndex: Int) -> Bool
    {
        guard let document else { return true }
        let line = document.line(at: charIndex)
        return charIndex > document.lineStarts[line] + document.indentLengths[line]
    }
}
