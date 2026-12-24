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
    /// A file's name over what changed in it, or over the file.
    case header
    /// A command, and what it printed.
    case command, output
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
        case .context, .added, .removed, .command: true
        case .plain, .hunk, .header, .output: false
        }
    }

    var foreground: Color {
        switch self {
        case .plain, .context, .added, .removed: Palette.textStrong
        case .header, .command: Palette.text
        case .hunk, .output: Palette.textTertiary
        }
    }

    /// The colour of the line's sign ("+", "-"), where it has one.
    var sign: Color? {
        switch self {
        case .added: Tone.done.color
        case .removed: Tone.failed.color
        case .command: Palette.textFaint
        case .plain, .context, .hunk, .header, .output: nil
        }
    }

    var background: Color? {
        switch self {
        case .plain, .context, .header, .command, .output: nil
        case .added: Palette.rowAdded
        case .removed: Palette.rowRemoved
        case .hunk: Palette.card
        }
    }
}

/// A file's name over its code: the name, then more quietly its folder and
/// what became of it. What changed in it stands at the other side.
nonisolated struct CodeHeading: Sendable, Equatable {
    var name: String
    var about: String
    var added = 0
    var removed = 0

    init(path: String, notes: [String] = [], added: Int = 0, removed: Int = 0) {
        name = StepWords.name(path)
        about = ([StepWords.folder(of: path)] + notes).filter { !$0.isEmpty }.joined(separator: " · ")
        (self.added, self.removed) = (added, removed)
    }

    var text: String { about.isEmpty ? name : "\(name) \(about)" }
}

/// A command and the lines it printed.
nonisolated struct CodeRun: Sendable, Equatable {
    var command: String
    var output: String
}

/// A stretch of text in one of the terminal's sixteen colours.
nonisolated struct CodeInk: Sendable, Equatable {
    var location: Int
    var length: Int
    var color: Int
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
    /// What a command printed in colour, as the terminal's sixteen.
    let inks: [CodeInk]
    /// What is said of a file beside its name, by the line of its name.
    let headings: [Int: CodeHeading]
    /// Number the lines (a file), or not (a diff, which says where it is).
    let numbered: Bool
    /// The first line's number: more than one for a part of a file.
    let firstLine: Int
    /// The first line with a number: a file's name over it has none.
    var firstNumbered: Int { headings[0] == nil ? 0 : 1 }
    /// Where each of a diff's files starts, by its path.
    let fileStarts: [String: Int]
    /// The longest line, in columns: how far an unwrapped page scrolls.
    let widestColumns: Int
    /// Tells two documents apart without comparing their text.
    let id = UUID()

    var lineCount: Int { lineStarts.count }
    /// What the gutter makes room for.
    var lastLine: Int { firstLine + lineCount - 1 - firstNumbered }

    /// A file of any size, made ready off the main thread.
    static func file(_ text: String, language: CodeLanguage?, firstLine: Int = 1, under path: String? = nil) async -> CodeDocument {
        await Task.detached(priority: .userInitiated) {
            CodeDocument(file: text, language: language, firstLine: firstLine, under: path)
        }.value
    }

    /// A diff of any size, made ready off the main thread.
    static func diff(_ diff: DiffState) async -> CodeDocument {
        await Task.detached(priority: .userInitiated) { CodeDocument(diff) }.value
    }

    /// What ran, made ready off the main thread.
    static func commands(_ runs: [CodeRun]) async -> CodeDocument {
        await Task.detached(priority: .userInitiated) { CodeDocument(runs) }.value
    }

    /// A file, or the part of it that starts at `firstLine`: its lines
    /// numbered and coloured as `language` reads, under its name if `path`
    /// is given.
    init(file text: String, language: CodeLanguage?, firstLine: Int = 1, under path: String? = nil) {
        // A final newline ends the last line; it does not start another.
        let body = text.hasSuffix("\n") ? String(text.dropLast()) : text
        var lines = body.split(separator: "\n", omittingEmptySubsequences: false).map { DisplayText.line($0) }
        let shown = lines.joined(separator: "\n")
        var spans = language?.spans(in: shown) ?? []
        var tones: [CodeTone] = [], headings: [Int: CodeHeading] = [:]
        if let path {
            let heading = CodeHeading(path: path)
            for i in spans.indices { spans[i].location += heading.text.utf16.count + 1 }
            lines.insert(heading.text, at: 0)
            (tones, headings) = ([.header], [0: heading])
        }
        self.init(lines: lines, tones: tones, spans: spans, headings: headings, numbered: true, firstLine: firstLine)
    }

    /// A diff: each file under its name, then what changed in it.
    init(_ diff: DiffState) {
        var lines: [(text: String, tone: CodeTone)] = diff.preface.map { ($0, .plain) }
        var headings: [Int: CodeHeading] = [:]
        var fileStarts: [String: Int] = [:]
        for file in diff.files {
            if !lines.isEmpty { lines.append(("", .plain)) }
            let heading = CodeHeading(path: file.change.path, notes: file.notes, added: file.change.added, removed: file.change.removed)
            fileStarts[file.change.path] = lines.count
            headings[lines.count] = heading
            lines.append((heading.text, .header))
            lines += file.lines.map { ($0.text, CodeTone($0.kind)) }
        }
        self.init(lines, headings: headings, fileStarts: fileStarts)
    }

    /// Commands and what each printed, one after the other.
    init(_ runs: [CodeRun]) {
        var lines: [(text: String, tone: CodeTone)] = []
        var inks: [CodeInk] = []
        var offset = 0
        func add(_ text: String, _ tone: CodeTone) {
            lines.append((text, tone))
            offset += DisplayText.line(text).utf16.count + 1
        }
        for run in runs {
            for (index, line) in run.command.split(separator: "\n").enumerated() {
                add((index == 0 ? "$" : " ") + line, .command)
            }
            for line in TaskLog.lines(of: run.output) {
                var place = offset
                for piece in line.runs {
                    let length = piece.text.utf16.count
                    if let color = piece.color, color > 0 { inks.append(CodeInk(location: place, length: length, color: color)) }
                    place += length
                }
                add(line.text, .output)
            }
        }
        self.init(lines, inks: inks)
    }

    /// Lines that each read as a tone.
    init(
        _ lines: [(text: String, tone: CodeTone)], inks: [CodeInk] = [], headings: [Int: CodeHeading] = [:],
        fileStarts: [String: Int] = [:]
    ) {
        let tones = lines.map(\.tone)
        self.init(lines: lines.map { DisplayText.line($0.text) }, tones: tones.allSatisfy { $0 == .plain } ? [] : tones,
                  inks: inks, headings: headings, fileStarts: fileStarts)
    }

    private init(
        lines: [String], tones: [CodeTone], spans: [SyntaxSpan] = [], inks: [CodeInk] = [],
        headings: [Int: CodeHeading] = [:], numbered: Bool = false, firstLine: Int = 1, fileStarts: [String: Int] = [:]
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
        text = lines.joined(separator: "\n")
        lineStarts = starts.isEmpty ? [0] : starts
        self.tones = tones
        self.indents = indents.isEmpty ? [0] : indents
        self.indentLengths = indentLengths.isEmpty ? [0] : indentLengths
        self.spans = spans
        self.inks = inks
        self.headings = headings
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
/// with nothing in it says so. Of a diff's files the one being read is in
/// focus.
struct CodeReader: View {
    let document: CodeDocument
    var wraps: Bool
    /// The file of a diff to open at; nil opens at the top.
    var path: String?

    var body: some View {
        if document.text.isEmpty {
            EmptyState(mark: .symbol("doc"), title: "Empty file")
        } else {
            CodeScroll(document: document, wraps: wraps, path: path, look: .page, room: 0, startsAtEnd: false)
        }
    }
}

/// The same behind one of the machine's rows, on the ground there and in
/// line with the row. `hidden`: how much of its lower end cannot be seen
/// just now; it can be scrolled past that.
struct CodeBehind: View {
    let document: CodeDocument
    let wraps: Bool
    let hidden: CGFloat
    /// Its end is what counts: it opens there and stays there.
    var startsAtEnd = false
    /// It is being written: a caret stands at its end.
    var isLive = false
    /// How tall it is, while its end is in sight; 0 while the user reads
    /// further up.
    var grew: (CGFloat) -> Void = { _ in }

    /// Where its lines start, under the row's name.
    static let textX: CGFloat = 66

    var body: some View {
        CodeScroll(document: document, wraps: wraps, path: nil, look: .behind, room: hidden, startsAtEnd: startsAtEnd, isLive: isLive, grew: grew)
    }
}

/// Where the code stands: on a page of its own, or behind a machine's row.
private enum CodeLook { case page, behind }

private struct CodeScroll: UIViewRepresentable {
    let document: CodeDocument
    let wraps: Bool
    let path: String?
    let look: CodeLook
    let room: CGFloat
    let startsAtEnd: Bool
    var isLive = false
    var grew: (CGFloat) -> Void = { _ in }

    func makeUIView(context: Context) -> CodeReaderView {
        CodeReaderView(look, startsAtEnd: startsAtEnd)
    }

    func updateUIView(_ view: CodeReaderView, context: Context) {
        view.outOfSight = room
        (view.text.isLive, view.grew) = (isLive, grew)
        view.show(document, wraps: wraps, at: path.flatMap { document.fileStarts[$0] })
    }
}

/// The reader: a text view that scrolls down, on a page that scrolls
/// sideways, with the line numbers over both at the left edge.
///
/// A text view lays its text out to its own width (UIKit keeps its text
/// container as wide as the view), so an unwrapped document is a text view
/// as wide as its widest line, and the sideways scrolling is the page's.
private final class CodeReaderView: UIView, UITextViewDelegate {
    private let page = UIScrollView()
    let text = CodeTextView()
    private let gutter = CodeGutterView()
    private let glass = FocusGlass()
    private var document: CodeDocument?
    private var wraps = true
    /// The line it opens at, held on to until the reader scrolls: the page
    /// gets its size and its bars after its text.
    private var opensAt: Int?
    /// The lines a diff's files start at, in order.
    private var files: [Int] = []
    /// Room under the text, for that line to be at the top however little
    /// follows it.
    private var room: CGFloat = 0
    private let look: CodeLook
    private var metrics: CodeMetrics
    /// It stays at its end, until the reader scrolls away from there.
    private var isAtEnd: Bool { didSet { if isAtEnd != oldValue { tellHeight() } } }
    var grew: (CGFloat) -> Void = { _ in }
    private var toldHeight: CGFloat = 0
    private let startsAtEnd: Bool
    /// How much of the lower end cannot be seen.
    var outOfSight: CGFloat = 0 {
        didSet { if outOfSight != oldValue { placeText() } }
    }

    init(_ look: CodeLook, startsAtEnd: Bool) {
        self.look = look
        self.startsAtEnd = startsAtEnd
        isAtEnd = startsAtEnd
        metrics = CodeMetrics(look, traits: UITraitCollection.current)
        super.init(frame: .zero)
        text.showsVerticalScrollIndicator = look == .page
        page.showsVerticalScrollIndicator = false
        page.indicatorStyle = .white
        page.scrollsToTop = false
        page.contentInsetAdjustmentBehavior = .never
        page.delegate = self
        text.contentInsetAdjustmentBehavior = .never
        text.delegate = self
        gutter.isUserInteractionEnabled = false
        gutter.backgroundColor = .clear
        gutter.metrics = metrics
        page.addSubview(text)
        addSubview(page)
        addSubview(gutter)
        addSubview(glass)
        registerForTraitChanges([UITraitPreferredContentSizeCategory.self]) { (view: CodeReaderView, _) in
            view.metrics = CodeMetrics(view.look, traits: view.traitCollection)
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
        files = document.fileStarts.values.sorted()
        text.textContainerInset = metrics.inset(document)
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
        placeText()
        page.horizontalScrollIndicatorInsets = UIEdgeInsets(top: 0, left: 0, bottom: safeAreaInsets.bottom, right: 0)
        if let start { text.scroll(toCharacter: start, margin: text.textContainerInset.top) }
        placeIndicator()
        placeGutter()
        glass.frame = bounds
        placeFocus()
        tellHeight()
    }

    /// Not during the update that laid it out.
    private func tellHeight() {
        let height = isAtEnd ? text.contentSize.height : 0
        guard startsAtEnd, height != toldHeight else { return }
        toldHeight = height
        Task { grew(height) }
    }

    /// Room for the bars, and for what cannot be seen of it.
    private func placeText() {
        let inset = UIEdgeInsets(top: safeAreaInsets.top, left: 0, bottom: safeAreaInsets.bottom + room + outOfSight, right: 0)
        if text.contentInset != inset { text.contentInset = inset }
        if isAtEnd { text.scrollToEnd() }
    }

    func scrollViewWillBeginDragging(_ scrollView: UIScrollView) {
        opensAt = nil
        isAtEnd = false
    }

    func scrollViewDidEndDecelerating(_ scrollView: UIScrollView) { isAtEnd = startsAtEnd && text.isAtEnd }

    func scrollViewDidEndDragging(_ scrollView: UIScrollView, willDecelerate: Bool) {
        if !willDecelerate { scrollViewDidEndDecelerating(scrollView) }
    }

    func scrollViewDidScroll(_ scrollView: UIScrollView) {
        if scrollView === text {
            placeGutter()
            placeFocus()
        } else {
            placeIndicator()
            // The numbers have no ground of their own for the code to pass under.
            gutter.alpha = 1 - page.contentOffset.x.ramp(0, 24)
        }
    }

    /// The file that is read has the focus: the one it was opened at, until
    /// it is scrolled.
    private func placeFocus() {
        glass.isHidden = true
        guard files.count > 1, let document else { return }
        let insets = text.contentInset, height = bounds.height - insets.top - safeAreaInsets.bottom
        let most = text.contentSize.height + insets.top + insets.bottom - bounds.height
        guard let reading = FileFocus.reading(at: text.contentOffset.y + insets.top, of: most, height: height) else { return }
        glass.isHidden = false
        glass.turn(to: insets.top + (opensAt == nil ? reading : text.textContainerInset.top), of: text.tops(ofLines: files, in: document))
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
        backgroundColor = .clear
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

    var isLive = false { didSet { if isLive != oldValue { placeCaret() } } }
    private let caret = UIView()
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
        let top = isLive && document.text.hasPrefix(textStorage.string) && textStorage.length > 0 ? lastLine.maxY : nil
        rows.document = document
        rows.right = metrics.right
        rows.counts = document.headings.compactMapValues(metrics.counts)
        attributedText = metrics.attributed(document)
        if let top { uncover(from: top) }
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
        let visible = CGRect(x: 0, y: contentOffset.y - textContainerInset.top, width: textContainer.size.width, height: bounds.height)
        let shown = rows.characterRange(forGlyphRange: rows.glyphRange(forBoundingRect: visible, in: textContainer), actualGlyphRange: nil)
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

/// Draws a diff's row tints across the whole page, not only under the text.
/// TextKit calls it on the main thread, where the text view sets it.
private nonisolated final class CodeLayoutManager: NSLayoutManager, NSLayoutManagerDelegate {
    nonisolated(unsafe) var document: CodeDocument?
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
            counts.draw(at: CGPoint(x: self.pageWidth - self.right - size.width, y: origin.y + rect.maxY - CodeMetrics.headingLift - size.height))
        }
    }

    override func drawBackground(forGlyphRange glyphsToShow: NSRange, at origin: CGPoint) {
        super.drawBackground(forGlyphRange: glyphsToShow, at: origin)
        guard let document, document.tones.contains(where: { self.tints[$0] != nil }),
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
        for (number, top) in lines where top < bounds.height && top > -metrics.lineHeight {
            let text = "\(number)" as NSString
            let size = text.size(withAttributes: attributes)
            text.draw(at: CGPoint(x: metrics.numberX(width: size.width, in: bounds.width), y: top + metrics.baselineLift), withAttributes: attributes)
        }
    }
}

/// The reader's type, scaled with Dynamic Type, on a line about one and a
/// half times its height, as long code reads best. Behind a row the code
/// starts where the row's name does, and a number or a sign stands in the
/// middle under its symbol.
private struct CodeMetrics {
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
