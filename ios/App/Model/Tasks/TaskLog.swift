import Foundation

// MARK: What the output page draws

/// A stretch of one line drawn one way.
nonisolated struct LogRun: Sendable, Equatable {
    var text: String
    /// An index into the sixteen terminal colours (0...15); nil is the default foreground.
    var color: Int?
    var bold: Bool
    var dim: Bool
}

/// One line of a task's output, made safe to draw (`DisplayText`).
nonisolated struct LogLine: Identifiable, Sendable, Equatable {
    /// Stable while the line is held: a line that grows keeps its id;
    /// lines loaded earlier get smaller ids.
    var id: Int
    var runs: [LogRun]
    /// The log bytes this line accounts for: its text, the escapes inside
    /// it and its newline. What the cap counts.
    var byteCount: Int

    /// The line's text with no styling.
    var text: String { runs.map(\.text).joined() }
}

// MARK: The log

/// The part of a task's output the page holds, read over HTTP in pages
/// whose offsets count bytes of the log.
///
/// The output is a process's raw output, so it is read as a terminal
/// would, simply: the sixteen colours, bold and dim are kept; every other
/// escape is dropped and never shown; `\r` returns to the start of the
/// line, and what is written next replaces it; backspace removes a
/// character. A cursor move to column 1 (`ESC [ G`, how Node's spinners
/// return) is read as a `\r`. No other cursor movement is followed.
///
/// **Reads that start inside the log.** The tail and every "Load earlier"
/// read start at a byte that may be in the middle of an escape, so until
/// the first point where the reading is surely in step (a newline, `\r`,
/// ESC, BEL, CAN or SUB, or 4 KiB) nothing is shown: an escape's tail is
/// never drawn as text. The first line's text as received is kept (up to
/// `rawLimit`), and "Load earlier" reads it again after the bytes before
/// it, so the line it joins is exactly what a single read would show,
/// with an escape cut at the join made whole. Lines further in keep the
/// style they were read with (the style at a read's start is unknown).
///
/// **The cap.** Every line knows how many log bytes it accounts for, so
/// `endOffset - startOffset` is always their sum, and dropping the oldest
/// lines moves `startOffset` to the byte where they ended: where a "Load
/// earlier" read must end. Following trims to `limitBytes`; reading
/// earlier output does not (the reader asked for it), and appends made
/// while the reader is not following do not either, so nothing the reader
/// is looking at disappears. The next append made while following trims
/// again.
nonisolated struct TaskLog: Sendable, Equatable {
    static let defaultLimitBytes = 512 * 1024
    /// The longest first line whose text is kept as received, to read it
    /// again when earlier output arrives. Past this the line is joined as
    /// it was drawn.
    static let rawLimit = 64 * 1024

    /// The most log bytes held while following.
    let limitBytes: Int

    /// Oldest first. The last line may be unfinished (no newline yet) and
    /// is replaced in place as more arrives.
    private(set) var lines: [LogLine] = []
    /// The byte range of the log that is held: [startOffset, endOffset).
    private(set) var startOffset: Int64 = 0
    private(set) var endOffset: Int64 = 0

    var isEmpty: Bool { lines.isEmpty }

    /// A whole output, held already: its lines as the page draws them.
    static func lines(of output: String) -> [LogLine] {
        var log = TaskLog(limitBytes: .max)
        log.reset(text: output, offset: 0, nextOffset: Int64(output.utf8.count))
        return log.lines
    }

    /// `lines` before they are made safe to draw, one for one.
    private var drafts: [LineDraft] = []
    /// The last line has no newline yet: what arrives next continues it.
    private var lastIsOpen = false
    /// Where the reading of the log's end is: what comes next continues from here.
    private var parser = LogParser(inStep: true)
    /// The first line's text as received, while the held range starts
    /// inside the log and the line is short enough to keep. Ends with its
    /// newline once that has arrived.
    private var firstRaw: String?
    private var nextID = 0

    init(limitBytes: Int = TaskLog.defaultLimitBytes) {
        self.limitBytes = max(0, limitBytes)
    }

    /// The first read (or a re-read from scratch): replaces everything.
    mutating func reset(text: String, offset: Int64, nextOffset: Int64) {
        guard offset >= 0, nextOffset >= offset else { return }
        drafts = []
        lines = []
        lastIsOpen = false
        startOffset = offset
        endOffset = offset
        parser = LogParser(inStep: offset == 0)
        firstRaw = offset > 0 ? "" : nil
        take(text, nextOffset: nextOffset)
        trim()
    }

    /// Text that follows what is held (`offset == endOffset`); anything
    /// else is ignored, so a stale or repeated read cannot duplicate lines.
    /// `following`: the reader is at the end, so the oldest lines past
    /// `limitBytes` are dropped.
    mutating func append(text: String, offset: Int64, nextOffset: Int64, following: Bool = true) {
        guard offset == endOffset, nextOffset > offset else { return }
        take(text, nextOffset: nextOffset)
        if following { trim() }
    }

    /// Text that ends where what is held starts (`nextOffset ==
    /// startOffset`); anything else is ignored. May hold more than
    /// `limitBytes`.
    mutating func prepend(text: String, offset: Int64, nextOffset: Int64) {
        guard nextOffset == startOffset, offset >= 0, offset < nextOffset else { return }
        guard let held = drafts.first else {
            // Nothing held: the same as a first read from there.
            reset(text: text, offset: offset, nextOffset: nextOffset)
            return
        }
        var reader = LogParser(inStep: offset == 0)
        var current = LineDraft()
        var added: [LineDraft] = []
        reader.feed(text, line: &current, finished: &added)

        var joined: LineDraft
        if let raw = firstRaw {
            // The held first line read again after what comes before it:
            // exactly the line one read would have given.
            reader.feed(raw, line: &current, finished: &added)
            let rawEnded = raw.utf8.last == 0x0A
            if rawEnded, let last = added.popLast() {
                joined = last
            } else {
                joined = current
            }
            joined.bytes += held.bytes - raw.utf8.count
            // The held text was all `raw`: the reader is where the log's end is.
            if !rawEnded { parser = reader }
        } else if current.bytes > 0 {
            // The first line is too long to have been kept: joined as drawn.
            joined = current
            joined.appendContent(of: held)
            joined.bytes += held.bytes
        } else {
            joined = held
        }
        joined.id = held.id

        var front = added + [joined]
        Self.correct(Int(nextOffset - offset) - text.utf8.count, in: &front, from: 0)
        let lowest = held.id ?? 0
        for i in added.indices { front[i].id = lowest - added.count + i }
        drafts.replaceSubrange(0..<1, with: front)
        lines.replaceSubrange(0..<1, with: front.map(Self.render))
        startOffset = offset

        if offset == 0 {
            firstRaw = nil
        } else if let newline = text.utf8.firstIndex(of: 0x0A) {
            firstRaw = Self.kept(String(text[...newline]))
        } else if let raw = firstRaw {
            firstRaw = Self.kept(text + raw)
        }
    }

    /// The last line with any visible text in `text`, without escapes,
    /// made safe, at most `limit` characters: what a status line shows.
    /// Nil if there is none. Read as the page reads (one parser), so a
    /// progress bar gives its latest state.
    static func lastLine(of text: String, limit: Int = 160) -> String? {
        var reader = LogParser(inStep: true)
        var current = LineDraft()
        var finished: [LineDraft] = []
        reader.feed(text, line: &current, finished: &finished)
        finished.append(current)
        let limit = max(1, limit)
        for line in finished.reversed() {
            let words = line.plainText.trimmingCharacters(in: .whitespaces)
            guard !words.isEmpty else { continue }
            let shown = DisplayText.visible(words)
            return shown.count > limit ? String(shown.prefix(limit - 1)) + "…" : shown
        }
        return nil
    }

    // MARK: Inside

    /// Reads `text` from the end of what is held, up to `nextOffset`.
    private mutating func take(_ text: String, nextOffset: Int64) {
        let from = lastIsOpen ? drafts.count - 1 : drafts.count
        var current = lastIsOpen ? drafts.removeLast() : LineDraft()
        var finished: [LineDraft] = []
        parser.feed(text, line: &current, finished: &finished)
        if var raw = firstRaw, raw.utf8.last != 0x0A {
            firstRaw = nil  // `raw` is the only reference: appended in place
            if let newline = text.utf8.firstIndex(of: 0x0A) {
                raw.append(contentsOf: text[...newline])
            } else {
                raw.append(contentsOf: text)
            }
            firstRaw = Self.kept(raw)
        }
        drafts.append(contentsOf: finished)
        lastIsOpen = current.bytes > 0
        if lastIsOpen { drafts.append(current) }

        let delta = Int(nextOffset - endOffset) - text.utf8.count
        if delta > 0 && drafts.isEmpty {
            // Bytes and no text: they still need a line to be counted in.
            drafts.append(LineDraft())
            lastIsOpen = true
        }
        Self.correct(delta, in: &drafts, from: from)
        for i in from..<drafts.count where drafts[i].id == nil {
            drafts[i].id = nextID
            nextID += 1
        }
        endOffset = nextOffset
        lines.removeSubrange(min(from, lines.count)...)
        lines.append(contentsOf: drafts[from...].map(Self.render))
    }

    /// Drops the oldest lines (never the last) while more than
    /// `limitBytes` is held.
    private mutating func trim() {
        var excess = Int(endOffset - startOffset) - limitBytes
        var count = 0
        var dropped = 0
        while excess > 0, count < drafts.count - 1 {
            excess -= drafts[count].bytes
            dropped += drafts[count].bytes
            count += 1
        }
        guard count > 0 else { return }
        drafts.removeFirst(count)
        lines.removeFirst(count)
        startOffset += Int64(dropped)
        // The first line now starts after a newline: nothing to read again.
        firstRaw = nil
    }

    /// The server replaces a broken character with U+FFFD, whose UTF-8
    /// length need not be the bytes it stands for; a read's lines are made
    /// to add up to its byte range. A surplus of text bytes is taken from
    /// the last lines read, never below zero.
    private static func correct(_ delta: Int, in drafts: inout [LineDraft], from start: Int) {
        if delta > 0, let last = drafts.indices.last {
            drafts[last].bytes += delta
        } else if delta < 0 {
            var rest = -delta
            var i = drafts.count - 1
            while rest > 0, i >= max(0, start) {
                let taken = min(rest, drafts[i].bytes)
                drafts[i].bytes -= taken
                rest -= taken
                i -= 1
            }
        }
    }

    private static func kept(_ raw: String) -> String? {
        raw.utf8.count <= rawLimit ? raw : nil
    }

    private static func render(_ draft: LineDraft) -> LogLine {
        var runs = draft.runs.map {
            LogRun(text: DisplayText.visible($0.text), color: $0.color, bold: $0.bold, dim: $0.dim)
        }
        if draft.overflowBytes > 0 {
            // The words of `DisplayText.line`'s marker: the text past the
            // limit is not kept, only its length (the tests hold the two
            // equal).
            runs.append(
                LogRun(
                    text: "  … [\(Formats.bytes(Int64(draft.overflowBytes))) more on this line]",
                    color: nil, bold: false, dim: false))
        }
        return LogLine(id: draft.id ?? 0, runs: runs, byteCount: draft.bytes)
    }
}
