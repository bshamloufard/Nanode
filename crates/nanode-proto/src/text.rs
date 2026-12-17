//! Cutting text on character boundaries, which every writer needs (README,
//! Text). Offsets on the wire count Unicode scalar values (`char`s); size
//! caps count bytes.

use serde_json::Value;

/// Bytes kept from the start of a truncated tool output (events.md, Items).
pub const TOOL_OUTPUT_HEAD_BYTES: usize = 8 * 1024;
/// Bytes kept from the end of a truncated tool output.
pub const TOOL_OUTPUT_TAIL_BYTES: usize = 24 * 1024;
/// The most tool output an event carries.
pub const TOOL_OUTPUT_CAP_BYTES: usize = TOOL_OUTPUT_HEAD_BYTES + TOOL_OUTPUT_TAIL_BYTES;
/// The window of `tool_output` text the control plane and the daemon hold for
/// an open item (events.md, Ephemeral deltas).
pub const STREAM_WINDOW_BYTES: usize = 32 * 1024;

/// The number of characters in `s`, the unit of every wire offset.
pub fn char_len(s: &str) -> usize {
    s.chars().count()
}

/// The longest prefix of `s` that is at most `max_bytes` long and ends on a
/// character boundary.
pub fn cut_to_bytes(s: &str, max_bytes: usize) -> &str {
    &s[..s.floor_char_boundary(max_bytes)]
}

/// The first `max_chars` characters of `s` (all of it when shorter).
pub fn cut_to_chars(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((end, _)) => &s[..end],
        None => s,
    }
}

/// `value` with every string in it longer than `max_bytes` cut to that and
/// marked as cut: `…[1234 bytes cut]` at its end, which readers look for.
pub fn cut_strings(value: &Value, max_bytes: usize) -> Value {
    match value {
        Value::String(s) => Value::String(cut_marked(s, max_bytes)),
        Value::Array(items) => Value::Array(items.iter().map(|v| cut_strings(v, max_bytes)).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), cut_strings(v, max_bytes)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// `s`, cut and marked as [`cut_strings`] does when it is longer than
/// `max_bytes`.
pub fn cut_marked(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let kept = cut_to_bytes(s, max_bytes);
    format!("{kept}…[{} bytes cut]", s.len() - kept.len())
}

/// The longest suffix of `s` that is at most `max_bytes` long and starts on a
/// character boundary.
pub fn tail_bytes(s: &str, max_bytes: usize) -> &str {
    let start = s.len().saturating_sub(max_bytes);
    &s[s.ceil_char_boundary(start)..]
}

/// The last `max_chars` characters of `s` (all of it when shorter).
pub fn tail_chars(s: &str, max_chars: usize) -> &str {
    let total = char_len(s);
    if total <= max_chars {
        return s;
    }
    match s.char_indices().nth(total - max_chars) {
        Some((start, _)) => &s[start..],
        None => "",
    }
}

/// The streaming window of an open `tool_output` item: the last
/// [`STREAM_WINDOW_BYTES`] of `s`, cut on a character boundary, and the number
/// of characters cut off before it (the snapshot's `text_offset`).
pub fn stream_window(s: &str) -> (&str, u64) {
    let window = tail_bytes(s, STREAM_WINDOW_BYTES);
    let cut = &s[..s.len() - window.len()];
    (window, char_len(cut) as u64)
}

/// The text of a tool output as an event carries it: all of it when it fits
/// in [`TOOL_OUTPUT_CAP_BYTES`], otherwise the first
/// [`TOOL_OUTPUT_HEAD_BYTES`] followed directly by the last
/// [`TOOL_OUTPUT_TAIL_BYTES`], each cut on a character boundary. Returns the
/// text and whether it was cut; the caller records `s.len()` as `total_bytes`.
///
/// The contract names no separator between the two parts, so none is added.
pub fn truncate_tool_output(s: &str) -> (String, bool) {
    if s.len() <= TOOL_OUTPUT_CAP_BYTES {
        return (s.to_owned(), false);
    }
    let head = cut_to_bytes(s, TOOL_OUTPUT_HEAD_BYTES);
    let tail = tail_bytes(s, TOOL_OUTPUT_TAIL_BYTES);
    let mut out = String::with_capacity(head.len() + tail.len());
    out.push_str(head);
    out.push_str(tail);
    (out, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_cuts_fall_on_char_boundaries() {
        // "é" is 2 bytes, "日" 3, "🦀" 4.
        let s = "aé日🦀b";
        assert_eq!(s.len(), 1 + 2 + 3 + 4 + 1);
        assert_eq!(cut_to_bytes(s, 0), "");
        assert_eq!(cut_to_bytes(s, 1), "a");
        assert_eq!(cut_to_bytes(s, 2), "a");
        assert_eq!(cut_to_bytes(s, 3), "aé");
        assert_eq!(cut_to_bytes(s, 5), "aé");
        assert_eq!(cut_to_bytes(s, 6), "aé日");
        assert_eq!(cut_to_bytes(s, 9), "aé日");
        assert_eq!(cut_to_bytes(s, 10), "aé日🦀");
        assert_eq!(cut_to_bytes(s, 100), s);

        assert_eq!(tail_bytes(s, 0), "");
        assert_eq!(tail_bytes(s, 1), "b");
        assert_eq!(tail_bytes(s, 4), "b");
        assert_eq!(tail_bytes(s, 5), "🦀b");
        assert_eq!(tail_bytes(s, 8), "日🦀b");
        assert_eq!(tail_bytes(s, 100), s);
    }

    #[test]
    fn cut_strings_say_so() {
        let input = serde_json::json!({ "path": "a.ts", "edits": [{ "new": "aé日🦀b" }], "n": 3 });
        assert_eq!(
            cut_strings(&input, 5),
            serde_json::json!({ "path": "a.ts", "edits": [{ "new": "aé…[8 bytes cut]" }], "n": 3 })
        );
    }

    #[test]
    fn char_cuts_count_scalar_values() {
        let s = "aé日🦀b";
        assert_eq!(char_len(s), 5);
        assert_eq!(cut_to_chars(s, 0), "");
        assert_eq!(cut_to_chars(s, 4), "aé日🦀");
        assert_eq!(cut_to_chars(s, 9), s);
        assert_eq!(tail_chars(s, 2), "🦀b");
        assert_eq!(tail_chars(s, 0), "");
        assert_eq!(tail_chars(s, 9), s);
    }

    #[test]
    fn stream_window_counts_cut_characters() {
        // 40 000 two-byte characters: 80 000 bytes.
        let s = "é".repeat(40_000);
        let (window, offset) = stream_window(&s);
        assert!(window.len() <= STREAM_WINDOW_BYTES);
        assert_eq!(window.len(), STREAM_WINDOW_BYTES);
        assert_eq!(offset as usize + char_len(window), 40_000);

        let short = "日本語";
        assert_eq!(stream_window(short), (short, 0));
    }

    #[test]
    fn tool_output_keeps_head_and_tail() {
        let short = "ok\n";
        assert_eq!(truncate_tool_output(short), (short.to_owned(), false));

        // Three-byte characters never divide 8 KiB or 24 KiB evenly.
        let long = format!("{}{}", "日".repeat(20_000), "x".repeat(10));
        let (text, truncated) = truncate_tool_output(&long);
        assert!(truncated);
        assert!(text.len() <= TOOL_OUTPUT_CAP_BYTES);
        assert!(text.starts_with('日'));
        assert!(text.ends_with("xxxxxxxxxx"));
        assert_eq!(
            cut_to_bytes(&text, TOOL_OUTPUT_HEAD_BYTES).len(),
            TOOL_OUTPUT_HEAD_BYTES - 2
        );
    }
}
