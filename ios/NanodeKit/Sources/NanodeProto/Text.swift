/// Text on the wire (contracts README, Text; a port of nanode-proto's
/// `text.rs`). Offsets into streamed text count Unicode scalar values, not
/// grapheme clusters (`String.count`) and not UTF-16 units
/// (`NSString.length`). Size caps count UTF-8 bytes. Every cut falls on a
/// scalar boundary.
public enum WireText {
    /// Bytes kept from the start of a truncated tool output (events.md, Items).
    public static let toolOutputHeadBytes = 8 * 1024
    /// Bytes kept from the end of a truncated tool output.
    public static let toolOutputTailBytes = 24 * 1024
    /// The most tool output an event carries.
    public static let toolOutputCapBytes = toolOutputHeadBytes + toolOutputTailBytes
    /// The window of `tool_output` text held for an open item.
    public static let streamWindowBytes = 32 * 1024

    /// The number of Unicode scalars in `s`, the unit of every wire offset.
    public static func scalarCount(_ s: some StringProtocol) -> Int {
        s.unicodeScalars.count
    }

    /// The first `maxScalars` scalars of `s` (all of it when shorter).
    public static func prefix(_ s: String, scalars maxScalars: Int) -> String {
        String(String.UnicodeScalarView(s.unicodeScalars.prefix(max(0, maxScalars))))
    }

    /// The last `maxScalars` scalars of `s` (all of it when shorter).
    public static func suffix(_ s: String, scalars maxScalars: Int) -> String {
        String(String.UnicodeScalarView(s.unicodeScalars.suffix(max(0, maxScalars))))
    }

    /// Everything after the first `count` scalars of `s`.
    public static func dropPrefix(_ s: String, scalars count: Int) -> String {
        String(String.UnicodeScalarView(s.unicodeScalars.dropFirst(max(0, count))))
    }

    /// The longest prefix of `s` that is at most `maxBytes` UTF-8 bytes long
    /// and ends on a scalar boundary.
    public static func prefix(_ s: String, bytes maxBytes: Int) -> String {
        var used = 0
        var end = s.unicodeScalars.startIndex
        for i in s.unicodeScalars.indices {
            let n = UTF8.width(s.unicodeScalars[i])
            if used + n > maxBytes { break }
            used += n
            end = s.unicodeScalars.index(after: i)
        }
        return String(String.UnicodeScalarView(s.unicodeScalars[..<end]))
    }

    /// The longest suffix of `s` that is at most `maxBytes` UTF-8 bytes long
    /// and starts on a scalar boundary.
    public static func suffix(_ s: String, bytes maxBytes: Int) -> String {
        var used = 0
        var start = s.unicodeScalars.endIndex
        var i = s.unicodeScalars.endIndex
        while i > s.unicodeScalars.startIndex {
            let prev = s.unicodeScalars.index(before: i)
            let n = UTF8.width(s.unicodeScalars[prev])
            if used + n > maxBytes { break }
            used += n
            start = prev
            i = prev
        }
        return String(String.UnicodeScalarView(s.unicodeScalars[start...]))
    }

    /// The streaming window of an open `tool_output` item: the last
    /// ``streamWindowBytes`` of `s`, and the number of scalars cut off
    /// before it (a snapshot's `text_offset`).
    public static func streamWindow(_ s: String) -> (window: String, offset: Int64) {
        let window = suffix(s, bytes: streamWindowBytes)
        return (window, Int64(scalarCount(s) - scalarCount(window)))
    }

    /// The text of a tool output as an event carries it: all of it when it
    /// fits in ``toolOutputCapBytes``, otherwise the first
    /// ``toolOutputHeadBytes`` followed directly (no separator) by the last
    /// ``toolOutputTailBytes``. Returns the text and whether it was cut.
    public static func truncateToolOutput(_ s: String) -> (text: String, truncated: Bool) {
        if s.utf8.count <= toolOutputCapBytes { return (s, false) }
        return (prefix(s, bytes: toolOutputHeadBytes) + suffix(s, bytes: toolOutputTailBytes), true)
    }
}
