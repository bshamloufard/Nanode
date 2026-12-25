//! The text of an open item, held while it streams so that a client that
//! subscribes in the middle sees all of it (events.md, Ephemeral deltas).

use nanode_proto::common::DeltaKind;
use nanode_proto::text::{STREAM_WINDOW_BYTES, char_len, cut_to_chars, tail_bytes};

/// The most text the hub holds for one open `text` or `reasoning` item: the
/// tail, for the snapshot in `caught_up` (daemon-protocol.md, Quotas). The
/// whole text arrives with `item.completed`.
pub const HELD_TEXT_BYTES: usize = 256 * 1024;

/// The most open items of one thread that hold text. Deltas for further
/// items are dropped until one completes.
pub const HELD_ITEMS_PER_THREAD: usize = 16;

/// The bytes held for an open item of this kind.
pub(super) fn held_cap(kind: &DeltaKind) -> usize {
    match kind {
        DeltaKind::ToolOutput => STREAM_WINDOW_BYTES,
        _ => HELD_TEXT_BYTES,
    }
}

/// Text held for one open item and delta kind.
#[derive(Debug)]
pub(super) struct HeldText {
    /// At least the last `cap` bytes of the text; up to a quarter more
    /// between trims, so that trimming is not a copy per delta.
    pub(super) text: String,
    /// Characters cut off before `text`.
    pub(super) base: u64,
    /// Characters in `text`.
    pub(super) chars: u64,
    /// The snapshot's limit in bytes.
    pub(super) cap: usize,
    /// A coalesced delta not yet forwarded: its offset, text and characters.
    pub(super) pending: Option<(u64, String, u64)>,
}

impl HeldText {
    pub(super) fn new(cap: usize) -> Self {
        Self {
            text: String::new(),
            base: 0,
            chars: 0,
            cap,
            pending: None,
        }
    }

    pub(super) fn len(&self) -> u64 {
        self.base + self.chars
    }

    /// The last `cap` bytes, cut on a character boundary, and the number of
    /// characters before them.
    pub(super) fn snapshot(&self) -> (u64, &str) {
        let tail = tail_bytes(&self.text, self.cap);
        let cut = &self.text[..self.text.len() - tail.len()];
        (self.base + char_len(cut) as u64, tail)
    }

    /// Apply a delta (events.md, guarantee 10). Returns `None` for a gap,
    /// else the bytes of held text it had to walk, which the caller counts
    /// against the connection's quota along with the delta itself.
    pub(super) fn apply(&mut self, offset: u64, text: &str) -> Option<usize> {
        if offset > self.len() {
            return None;
        }
        let mut walked = 0;
        if offset < self.base {
            self.text.clear();
            self.base = offset;
            self.chars = 0;
        } else if offset < self.len() {
            let keep = offset - self.base;
            let cut = cut_to_chars(&self.text, usize::try_from(keep).unwrap_or(usize::MAX)).len();
            walked += cut;
            self.text.truncate(cut);
            self.chars = keep;
        }
        let text_chars = char_len(text) as u64;
        self.text.push_str(text);
        self.chars += text_chars;
        let limit = self.cap + self.cap / 4;
        if self.text.len() > limit {
            let (base, tail) = self.snapshot();
            let cut = self.text.len() - tail.len();
            walked += self.text.len();
            self.chars -= base - self.base;
            self.base = base;
            self.text.drain(..cut);
        }
        self.pending = Some(match self.pending.take() {
            Some((p_off, mut p_text, p_chars)) if offset >= p_off && offset <= p_off + p_chars => {
                let keep = offset - p_off;
                if keep < p_chars {
                    let cut = cut_to_chars(&p_text, usize::try_from(keep).unwrap_or(usize::MAX)).len();
                    walked += cut;
                    p_text.truncate(cut);
                }
                p_text.push_str(text);
                (p_off, p_text, keep + text_chars)
            }
            // A rewind before what is pending (a repair delta), a jump the
            // held text already covers, or nothing pending: the new delta
            // alone brings any viewer up to date from its offset.
            _ => (offset, text.to_owned(), text_chars),
        });
        if self.pending.as_ref().is_some_and(|(_, p, _)| p.len() > limit) {
            // Forward the tail only; a viewer further behind sees a gap and
            // waits for `item.completed`.
            let (base, tail) = self.snapshot();
            walked += self.text.len();
            self.pending = Some((base, tail.to_owned(), self.len() - base));
        }
        Some(walked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_text_follows_guarantee_ten() {
        let mut h = HeldText::new(HELD_TEXT_BYTES);
        assert!(h.apply(0, "hello").is_some());
        assert!(h.apply(5, " world").is_some());
        assert_eq!(h.text, "hello world");
        assert_eq!(h.pending, Some((0, "hello world".into(), 11)));
        // A gap is refused and changes nothing.
        assert!(h.apply(20, "x").is_none());
        assert_eq!(h.text, "hello world");
        // A rewind truncates and appends.
        assert!(h.apply(5, "!").is_some());
        assert_eq!(h.text, "hello!");
        assert_eq!(h.pending, Some((0, "hello!".into(), 6)));
        h.pending = None;
        // A repair delta at offset 0 replaces everything.
        assert!(h.apply(0, "héllo").is_some());
        assert_eq!(h.text, "héllo");
        assert_eq!(h.len(), 5);
    }

    #[test]
    fn tool_output_keeps_a_window() {
        let mut h = HeldText::new(STREAM_WINDOW_BYTES);
        let big = "é".repeat(20_000);
        assert!(h.apply(0, &big).is_some());
        let (offset, text) = h.snapshot();
        assert!(text.len() <= STREAM_WINDOW_BYTES);
        assert_eq!(offset as usize + char_len(text), 20_000);
        assert_eq!(h.len(), 20_000);
        assert!(h.apply(20_000, "x").is_some());
        assert_eq!(h.len(), 20_001);
    }

    #[test]
    fn held_text_stays_near_its_cap_and_counts_its_work() {
        let cap = 1024;
        let mut h = HeldText::new(cap);
        let mut sent = 0u64;
        for _ in 0..1000 {
            let walked = h.apply(sent, "ab€").unwrap();
            sent += 3;
            assert!(h.text.len() <= cap + cap / 4);
            // Appending walks nothing unless it trims.
            assert!(walked == 0 || walked > cap);
        }
        assert_eq!(h.len(), sent);
        assert_eq!(h.chars, char_len(&h.text) as u64);
        let (offset, text) = h.snapshot();
        assert!(text.len() <= cap && text.len() > cap - 5);
        assert_eq!(offset + char_len(text) as u64, sent);
        // What is pending is cut to the same tail.
        let (p_off, p_text, p_chars) = h.pending.clone().unwrap();
        assert!(p_text.len() <= cap + cap / 4);
        assert_eq!(p_off + p_chars, sent);
        // A rewind into held text counts the bytes walked to find it.
        h.pending = None;
        let walked = h.apply(sent - 10, "z").unwrap();
        assert!(walked > cap / 2, "{walked}");
    }
}
