import SwiftUI
import UIKit

// Reading code: a file, a diff, an artifact's text. One reader for all of
// them: a text view that scrolls down, on a page that scrolls sideways when
// lines are unwrapped; line numbers in a gutter that stays put; the code
// coloured by what it is (`CodePalette`), and a diff's rows by what
// changed.
//
// A diff is the one place a surface takes a hue: a run of added or removed
// lines sits on a solid dark tint, because there the tint is the data. The
// code on it stays grey, so it reads as code; the sign before it is the
// mark.

/// What a line says, which picks its colours.
nonisolated enum CodeTone: Sendable, Hashable {
    case plain
    /// A diff's line that stayed as it was.
    case context
    case added
    case removed
    /// Where a diff's next lines are: "Line 40".
    case hunk
    /// A file's name over what changed in it.
    case header
    /// What goes with the name: the file's folder, and that it is new.
    case note
}

extension CodeTone {
    nonisolated init(_ kind: DiffLineKind) {
        switch kind {
        case .added: self = .added
        case .removed: self = .removed
        case .hunk: self = .hunk
        case .context: self = .context
        }
    }

    /// Its line starts with a diff's sign, or the blank in its place.
    nonisolated var isSigned: Bool {
        switch self {
        case .context, .added, .removed: true
        case .plain, .hunk, .header, .note: false
        }
    }

    var foreground: Color {
        switch self {
        case .plain, .context, .added, .removed: Palette.textStrong
        case .header: Palette.text
        case .hunk, .note: Palette.textTertiary
        }
    }

    /// The colour of the line's sign ("+", "-"), where it has one.
    var sign: Color? {
        switch self {
        case .added: Tone.done.color
        case .removed: Tone.failed.color
        case .plain, .context, .hunk, .header, .note: nil
        }
    }

    var background: Color? {
        switch self {
        case .plain, .context, .header, .note: nil
        case .added: Palette.rowAdded
        case .removed: Palette.rowRemoved
        case .hunk: Palette.card
        }
    }
}

// MARK: - The document

/// Code to read, made ready to draw: its text as it is shown, where each
/// line starts, how each line reads and which spans to colour.
nonisolated struct CodeDocument: Sendable {
    /// Lines joined by "\n", each escaped and cut as `DisplayText.line` draws it.
    let text: String
    /// Each line's first UTF-16 offset in `text`.
    let lineStarts: [Int]
    /// Each line's tone; empty when every line is plain.
    let tones: [CodeTone]
    /// Each line's indentation in columns (a tab is four): a wrapped line
    /// continues under its own code, not under the margin.
    let indents: [Int]
    /// Each line's indentation in UTF-16 units: where its code starts.
    let indentLengths: [Int]
    let spans: [SyntaxSpan]
    /// Number the lines (a file), or not (a diff, which says where it is).
    let numbered: Bool
    /// The first line's number: more than one for a part of a file.
    let firstLine: Int
    /// Where each of a diff's files starts, by its path.
    let fileStarts: [String: Int]
    /// The longest line, in columns: how far an unwrapped page scrolls.
    let widestColumns: Int
    /// Tells two documents apart without comparing their text.
    let id = UUID()

    var lineCount: Int { lineStarts.count }
    /// What the gutter makes room for.
    var lastLine: Int { firstLine + lineCount - 1 }

    /// A file of any size, made ready off the main thread.
    static func file(_ text: String, language: CodeLanguage?) async -> CodeDocument {
        await Task.detached(priority: .userInitiated) { CodeDocument(file: text, language: language) }.value
    }

    /// A diff of any size, made ready off the main thread.
    static func diff(_ diff: DiffState) async -> CodeDocument {
        await Task.detached(priority: .userInitiated) { CodeDocument(diff) }.value
    }

    /// A file, or the part of it that starts at `firstLine`: its lines
    /// numbered and coloured as `language` reads.
    init(file text: String, language: CodeLanguage?, firstLine: Int = 1) {
        // A final newline ends the last line; it does not start another.
        let body = text.hasSuffix("\n") ? String(text.dropLast()) : text
        let lines = body.split(separator: "\n", omittingEmptySubsequences: false).map { DisplayText.line($0) }
        let shown = lines.joined(separator: "\n")
        self.init(lines: lines, text: shown, tones: [],
                  spans: language?.spans(in: shown) ?? [], numbered: true, firstLine: firstLine)
    }

    /// A diff: each file under its name, then what changed in it.
    init(_ diff: DiffState) {
        var lines: [(text: String, tone: CodeTone)] = diff.preface.map { ($0, .plain) }
        var fileStarts: [String: Int] = [:]
        for file in diff.files {
            if !lines.isEmpty { lines.append(("", .plain)) }
            let path = file.change.path
            fileStarts[path] = lines.count
            lines.append((StepWords.name(path), .header))
            let about = ([StepWords.folder(of: path)] + file.notes).filter { !$0.isEmpty }
            if !about.isEmpty { lines.append((about.joined(separator: " · "), .note)) }
            lines += file.lines.map { ($0.text, CodeTone($0.kind)) }
        }
        self.init(lines, fileStarts: fileStarts)
    }

    /// Lines that each read as a tone.
    init(_ lines: [(text: String, tone: CodeTone)], fileStarts: [String: Int] = [:]) {
        let shown = lines.map { DisplayText.line($0.text) }
        let tones = lines.map(\.tone)
        self.init(lines: shown, text: shown.joined(separator: "\n"),
                  tones: tones.allSatisfy { $0 == .plain } ? [] : tones, spans: [], numbered: false,
                  fileStarts: fileStarts)
    }

    private init(
        lines: [String], text: String, tones: [CodeTone], spans: [SyntaxSpan], numbered: Bool, firstLine: Int = 1,
        fileStarts: [String: Int] = [:]
    ) {
        var starts: [Int] = []
        var indents: [Int] = []
        var indentLengths: [Int] = []
        var widest = 0
        starts.reserveCapacity(lines.count)
        indents.reserveCapacity(lines.count)
        var offset = 0
        for (index, line) in lines.enumerated() {
            starts.append(offset)
            offset += line.utf16.count + 1
            let signed = tones.indices.contains(index) && tones[index].isSigned
            var indent = 0
            var indentLength = 0
            var columns = 0
            var leading = true
            for scalar in line.unicodeScalars {
                // A diff's sign stands clear of the code, which starts after
                // it: it takes two columns.
                let isSign = signed && columns == 0
                let width = isSign ? 2 : scalar == "\t" ? 4 - columns % 4 : (scalar.value < 0x1100 ? 1 : 2)
                if leading {
                    if isSign || scalar == " " || scalar == "\t" { indent += width; indentLength += 1 } else { leading = false }
                }
                columns += width
            }
            indents.append(indent)
            indentLengths.append(indentLength)
            widest = max(widest, columns)
        }
        self.text = text
        lineStarts = starts.isEmpty ? [0] : starts
        self.tones = tones
        self.indents = indents.isEmpty ? [0] : indents
        self.indentLengths = indentLengths.isEmpty ? [0] : indentLengths
        self.spans = spans
        self.numbered = numbered
        self.firstLine = firstLine
        self.fileStarts = fileStarts
        widestColumns = widest
    }

    /// The line that holds UTF-16 offset `offset`.
    func line(at offset: Int) -> Int {
        var low = 0
        var high = lineStarts.count - 1
        while low < high {
            let mid = (low + high + 1) / 2
            if lineStarts[mid] <= offset { low = mid } else { high = mid - 1 }
        }
        return low
    }

    func tone(ofLine line: Int) -> CodeTone {
        tones.indices.contains(line) ? tones[line] : .plain
    }
}

// MARK: - The reader

/// A document, full page: scrolls down, and sideways when `wraps` is off.
/// Its text can be selected and copied; the line numbers cannot. A file
/// with nothing in it says so.
struct CodeReader: View {
    let document: CodeDocument
    var wraps: Bool
    /// The file of a diff to open at; nil opens at the top.
    var path: String?

    var body: some View {
        if document.text.isEmpty {
            EmptyState(mark: .symbol("doc"), title: "Empty file")
        } else {
            CodeScroll(document: document, wraps: wraps, path: path)
        }
    }
}

private struct CodeScroll: UIViewRepresentable {
    let document: CodeDocument
    let wraps: Bool
    let path: String?

    func makeUIView(context: Context) -> CodeReaderView {
        CodeReaderView()
    }

    func updateUIView(_ view: CodeReaderView, context: Context) {
        view.show(document, wraps: wraps, at: path.flatMap { document.fileStarts[$0] })
    }
}

/// The reader: a text view that scrolls down, on a page that scrolls
/// sideways, with the line numbers over both at the left edge.
///
/// A text view lays its text out to its own width (UIKit keeps its text
/// container as wide as the view), so an unwrapped document is a text view
/// as wide as its widest line, and the sideways scrolling is the page's.
final class CodeReaderView: UIView, UITextViewDelegate {
    private let page = UIScrollView()
    private let text = CodeTextView()
    private let gutter = CodeGutterView()
    private var document: CodeDocument?
    private var wraps = true
    /// The line it opens at, held on to until the reader scrolls: the page
    /// gets its size and its bars after its text.
    private var opensAt: Int?
    /// Room under the text, for that line to be at the top however little
    /// follows it.
    private var room: CGFloat = 0
    private var metrics = CodeMetrics(traits: UITraitCollection.current)

    init() {
        super.init(frame: .zero)
        backgroundColor = UIColor(Palette.background)
        page.showsVerticalScrollIndicator = false
        page.indicatorStyle = .white
        page.scrollsToTop = false
        page.contentInsetAdjustmentBehavior = .never
        page.delegate = self
        text.contentInsetAdjustmentBehavior = .never
        text.delegate = self
        gutter.isUserInteractionEnabled = false
        gutter.backgroundColor = backgroundColor
        gutter.metrics = metrics
        page.addSubview(text)
        addSubview(page)
        addSubview(gutter)
        registerForTraitChanges([UITraitPreferredContentSizeCategory.self]) { (view: CodeReaderView, _) in
            view.metrics = CodeMetrics(traits: view.traitCollection)
            view.gutter.metrics = view.metrics
            if let document = view.document {
                view.document = nil
                view.show(document, wraps: view.wraps, at: view.opensAt)
            }
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    func show(_ document: CodeDocument, wraps: Bool, at line: Int?) {
        let changed = document.id != self.document?.id
        guard changed || wraps != self.wraps else { return }
        if changed { (opensAt, room) = (line, 0) }
        // Turning wrapping on or off keeps the same line at the top.
        let anchor = changed ? nil : text.topCharacter()
        self.document = document
        self.wraps = wraps
        gutter.isHidden = !document.numbered
        text.textContainerInset = UIEdgeInsets(
            top: Spacing.m, left: document.numbered ? metrics.gutterWidth(lastLine: document.lastLine) : Layout.pageMargin,
            bottom: Spacing.xl, right: Layout.pageMargin)
        if changed { text.show(document, metrics: metrics) }
        page.contentOffset.x = 0
        setNeedsLayout()
        layoutIfNeeded()
        if let anchor { text.scroll(toCharacter: anchor) }
    }

    /// The text view's width: the screen when lines wrap; unwrapped, the
    /// widest line, up to `CodeMetrics.widestPage`.
    private var pageWidth: CGFloat {
        guard let document, !wraps else { return bounds.width }
        let inset = text.textContainerInset
        let width = inset.left + CGFloat(document.widestColumns + 1) * metrics.advance + inset.right
        return max(bounds.width, min(width.rounded(.up), CodeMetrics.widestPage))
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        page.frame = bounds
        let size = CGSize(width: pageWidth, height: bounds.height)
        if text.frame.size != size { text.frame = CGRect(origin: .zero, size: size) }
        page.contentSize = size
        let start = bounds.width > 0 ? opensAt.flatMap { document?.lineStarts[$0] } : nil
        if let start {
            room = max(0, bounds.height - safeAreaInsets.top - safeAreaInsets.bottom - text.height(fromCharacter: start))
        }
        let inset = UIEdgeInsets(top: safeAreaInsets.top, left: 0, bottom: safeAreaInsets.bottom + room, right: 0)
        if text.contentInset != inset { text.contentInset = inset }
        page.horizontalScrollIndicatorInsets = UIEdgeInsets(top: 0, left: 0, bottom: safeAreaInsets.bottom, right: 0)
        if let start { text.scroll(toCharacter: start, margin: text.textContainerInset.top) }
        placeIndicator()
        placeGutter()
    }

    func scrollViewWillBeginDragging(_ scrollView: UIScrollView) {
        opensAt = nil
    }

    func scrollViewDidScroll(_ scrollView: UIScrollView) {
        if scrollView === text { placeGutter() } else { placeIndicator() }
    }

    /// The text view's scroll bar, at the right edge of what is on screen
    /// rather than of the page.
    private func placeIndicator() {
        let right = max(0, text.bounds.width - page.contentOffset.x - page.bounds.width)
        text.verticalScrollIndicatorInsets = UIEdgeInsets(
            top: safeAreaInsets.top, left: 0, bottom: safeAreaInsets.bottom, right: right)
    }

    private func placeGutter() {
        guard let document, document.numbered else { return }
        gutter.frame = CGRect(x: 0, y: 0, width: metrics.gutterWidth(lastLine: document.lastLine), height: bounds.height)
        gutter.lines = text.visibleLineNumbers(document)
    }
}

/// The reader's text. TextKit 1, for its line fragments: the gutter numbers
/// them, and the layout manager tints a diff's rows edge to edge.
private final class CodeTextView: UITextView {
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
        backgroundColor = UIColor(Palette.background)
        indicatorStyle = .white
        alwaysBounceVertical = true
        tintColor = UIColor(Palette.text)
        textDragInteraction?.isEnabled = false
        rows.tints = Dictionary(uniqueKeysWithValues: [CodeTone.added, .removed, .hunk].compactMap { tone in
            tone.background.map { (tone, UIColor($0).cgColor) }
        })
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    func show(_ document: CodeDocument, metrics: CodeMetrics) {
        rows.document = document
        attributedText = metrics.attributed(document)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        rows.pageWidth = bounds.width
    }

    /// Each line that starts on screen: its number and its top, measured
    /// from the top of the view.
    func visibleLineNumbers(_ document: CodeDocument) -> [(number: Int, top: CGFloat)] {
        guard textStorage.length > 0 else { return [] }
        let origin = CGPoint(x: textContainerInset.left, y: textContainerInset.top)
        let visible = CGRect(x: 0, y: contentOffset.y - origin.y, width: textContainer.size.width, height: bounds.height)
        let glyphs = rows.glyphRange(forBoundingRect: visible, in: textContainer)
        let string = textStorage.string as NSString
        var out: [(Int, CGFloat)] = []
        rows.enumerateLineFragments(forGlyphRange: glyphs) { rect, _, _, range, _ in
            let character = self.rows.characterIndexForGlyph(at: range.location)
            guard character == 0 || string.character(at: character - 1) == 0x0A else { return }
            out.append((document.line(at: character) + document.firstLine, rect.minY + origin.y - self.contentOffset.y))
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

/// Draws a diff's row tints across the whole page, not only under the text.
/// TextKit calls it on the main thread, where the text view sets it.
private nonisolated final class CodeLayoutManager: NSLayoutManager, NSLayoutManagerDelegate {
    nonisolated(unsafe) var document: CodeDocument?
    /// Each tone's row tint.
    nonisolated(unsafe) var tints: [CodeTone: CGColor] = [:]
    /// How wide a row is drawn: the page, or the screen when it is wider.
    nonisolated(unsafe) var pageWidth: CGFloat = 0

    override func drawBackground(forGlyphRange glyphsToShow: NSRange, at origin: CGPoint) {
        super.drawBackground(forGlyphRange: glyphsToShow, at: origin)
        guard let document, !document.tones.isEmpty,
              let context = UIGraphicsGetCurrentContext() else { return }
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
    func layoutManager(_ layoutManager: NSLayoutManager, shouldBreakLineByWordBeforeCharacterAt charIndex: Int) -> Bool {
        guard let document else { return true }
        let line = document.line(at: charIndex)
        return charIndex > document.lineStarts[line] + document.indentLengths[line]
    }
}

/// The line numbers, right-aligned, at the left edge of what is on screen.
private final class CodeGutterView: UIView {
    var lines: [(number: Int, top: CGFloat)] = [] { didSet { setNeedsDisplay() } }
    var metrics: CodeMetrics?

    override init(frame: CGRect) {
        super.init(frame: frame)
        contentMode = .redraw
        isAccessibilityElement = false
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func draw(_ rect: CGRect) {
        guard let metrics else { return }
        let attributes = metrics.numberAttributes
        let right = bounds.width - metrics.gutterGap
        for (number, top) in lines where top < bounds.height && top > -metrics.lineHeight {
            let text = "\(number)" as NSString
            let size = text.size(withAttributes: attributes)
            text.draw(at: CGPoint(x: right - size.width, y: top + metrics.baselineLift), withAttributes: attributes)
        }
    }
}

/// The reader's type: 13 pt monospaced, scaled with Dynamic Type, on a
/// line 1.45 times its height, as long code reads best.
private struct CodeMetrics {
    let font: UIFont
    let lineHeight: CGFloat
    /// One column.
    let advance: CGFloat
    /// How far a line's glyphs sit above the bottom of the taller line.
    let baselineLift: CGFloat
    let gutterGap: CGFloat = Spacing.m
    /// The widest an unwrapped page gets; a longer line (a minified file)
    /// wraps there, so the page stays small enough to draw.
    static let widestPage: CGFloat = 4096

    init(traits: UITraitCollection) {
        let base = UIFont.monospacedSystemFont(ofSize: 13, weight: .regular)
        font = UIFontMetrics(forTextStyle: .footnote).scaledFont(for: base, compatibleWith: traits)
        lineHeight = (font.lineHeight * 1.45).rounded()
        advance = ("0" as NSString).size(withAttributes: [.font: font]).width
        baselineLift = ((lineHeight - font.lineHeight) / 2).rounded()
    }

    /// The page margin, the widest number, and the gap before the code.
    func gutterWidth(lastLine: Int) -> CGFloat {
        let digits = max(2, String(lastLine).count)
        return Layout.pageMargin + CGFloat(digits) * advance + gutterGap
    }

    var numberAttributes: [NSAttributedString.Key: Any] {
        [.font: font, .foregroundColor: UIColor(Palette.textFaint)]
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
        func style(_ indent: Int) -> NSParagraphStyle {
            if let s = styles[indent] { return s }
            let s = NSMutableParagraphStyle()
            s.minimumLineHeight = lineHeight
            s.maximumLineHeight = lineHeight
            s.headIndent = CGFloat(indent + 2) * advance
            s.defaultTabInterval = 4 * advance
            s.tabStops = []
            styles[indent] = s
            return s
        }
        var runStart = 0
        for line in 0..<document.lineCount {
            let isLast = line == document.lineCount - 1
            if !isLast && document.indents[line + 1] == document.indents[runStart] { continue }
            let from = document.lineStarts[runStart]
            let to = isLast ? length : document.lineStarts[line + 1]
            out.addAttribute(.paragraphStyle, value: style(document.indents[runStart]), range: NSRange(location: from, length: to - from))
            runStart = line + 1
        }
        for span in document.spans where span.location + span.length <= length {
            out.addAttribute(.foregroundColor, value: UIColor(CodePalette.color(span.kind)),
                             range: NSRange(location: span.location, length: span.length))
        }
        if !document.tones.isEmpty {
            let semibold = UIFontMetrics(forTextStyle: .footnote).scaledFont(
                for: UIFont.monospacedSystemFont(ofSize: 13, weight: .semibold))
            for (line, tone) in document.tones.enumerated() where tone != .plain {
                let from = document.lineStarts[line]
                let to = line + 1 < document.lineCount ? document.lineStarts[line + 1] - 1 : length
                guard to > from else { continue }
                out.addAttribute(.foregroundColor, value: UIColor(tone.foreground), range: NSRange(location: from, length: to - from))
                if tone == .header { out.addAttribute(.font, value: semibold, range: NSRange(location: from, length: to - from)) }
                let first = NSRange(location: from, length: 1)
                // Its second column is drawn, not written: what is copied
                // is what git wrote.
                if tone.isSigned { out.addAttribute(.kern, value: advance, range: first) }
                if let sign = tone.sign { out.addAttribute(.foregroundColor, value: UIColor(sign), range: first) }
            }
        }
        return out
    }
}

// MARK: - Options

/// The reader's menu: wrap lines, and copy what it shows.
struct CodeOptions: View {
    @Binding var wraps: Bool
    let copy: () -> Void

    var body: some View {
        Menu {
            Toggle(isOn: $wraps) {
                Label("Wrap lines", systemImage: "arrow.turn.down.left")
            }
            Button(action: copy) {
                Label("Copy all", systemImage: "doc.on.doc")
            }
        } label: {
            Image(systemName: "ellipsis")
                .accessibilityLabel("Options")
        }
    }
}

extension CodeReader {
    /// Whether the reader wraps lines: kept for every file and diff.
    static let wrapsKey = "codeReaderWraps"
}
