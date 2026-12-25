//! The lines of a `text/event-stream`, taken from its chunks as they come.

/// The most room kept from one line for the next: a long line's is given
/// back at its end.
const KEPT_ROOM: usize = 64 << 10;

/// Takes a stream's chunks apart into lines. A line that lies whole in one
/// chunk is not copied.
#[derive(Debug)]
pub(super) struct Lines {
    /// The start of a line that no chunk has ended yet.
    begun: Vec<u8>,
    /// `begun` is the line handed out last, to be cleared.
    handed_out: bool,
    /// The line being read is longer than `max`.
    too_long: bool,
    max: usize,
}

/// What [`Lines::next`] finds.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Line<'a> {
    /// A line, without its line end.
    Whole(&'a [u8]),
    /// So many bytes of a line too long to keep.
    Unread(usize),
}

impl Lines {
    /// Lines of at most `max` bytes; longer ones are not kept.
    pub(super) fn up_to(max: usize) -> Self {
        Self {
            begun: Vec::new(),
            handed_out: false,
            too_long: false,
            max,
        }
    }

    /// The next line that `chunk` ends, taken off `chunk`. With `None`, all
    /// of `chunk` is taken and the next one goes on from there.
    pub(super) fn next<'a, 'c: 'a>(&'a mut self, chunk: &mut &'c [u8]) -> Option<Line<'a>> {
        if std::mem::take(&mut self.handed_out) {
            self.begun.clear();
            self.begun.shrink_to(KEPT_ROOM);
        }
        if chunk.is_empty() {
            return None;
        }
        let (part, ended) = match chunk.iter().position(|&b| b == b'\n') {
            Some(end) => {
                let part = &chunk[..end];
                *chunk = &chunk[end + 1..];
                (part, true)
            }
            None => (std::mem::take(chunk), false),
        };
        if self.too_long {
            self.too_long = !ended;
            return Some(Line::Unread(part.len()));
        }
        let length = self.begun.len() + part.len();
        if length > self.max {
            self.begun = Vec::new();
            self.too_long = !ended;
            return Some(Line::Unread(length));
        }
        if ended && self.begun.is_empty() {
            return Some(Line::Whole(part));
        }
        self.begun.extend_from_slice(part);
        self.handed_out = ended;
        ended.then_some(Line::Whole(&self.begun))
    }

    /// The room held for a line.
    #[cfg(test)]
    pub(super) fn room(&self) -> usize {
        self.begun.capacity()
    }
}

/// What a `data` line carries; `None` for any other line.
pub(super) fn data(line: &[u8]) -> Option<&[u8]> {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let data = line.strip_prefix(b"data:")?;
    Some(data.strip_prefix(b" ").unwrap_or(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every line of `chunks`, with `[n]` for `n` bytes not kept.
    fn read(max: usize, chunks: &[&str]) -> Vec<String> {
        let mut lines = Lines::up_to(max);
        let mut out = Vec::new();
        for chunk in chunks {
            let mut rest = chunk.as_bytes();
            while let Some(line) = lines.next(&mut rest) {
                out.push(match line {
                    Line::Whole(line) => String::from_utf8_lossy(line).into_owned(),
                    Line::Unread(bytes) => format!("[{bytes}]"),
                });
            }
        }
        out
    }

    #[test]
    fn lines_are_the_same_however_the_chunks_fall() {
        assert_eq!(read(9, &["one\ntwo\n\nthree\nfo"]), ["one", "two", "", "three"]);
        assert_eq!(
            read(9, &["on", "e\ntw", "", "o\n", "\nth", "r", "ee\nfo"]),
            ["one", "two", "", "three"]
        );
    }

    #[test]
    fn a_line_too_long_is_counted_and_the_next_one_read() {
        assert_eq!(read(3, &["toolong\nabc\n"]), ["[7]", "abc"]);
        assert_eq!(
            read(3, &["to", "ol", "ong", "\nabc\n"]),
            ["[4]", "[3]", "[0]", "abc"]
        );
    }

    #[test]
    fn the_room_of_a_long_line_is_given_back() {
        let mut lines = Lines::up_to(1 << 20);
        let half = vec![b'a'; 512 << 10];
        assert_eq!(lines.next(&mut &half[..]), None);
        assert!(lines.next(&mut &b"\n"[..]).is_some());
        assert_eq!(lines.next(&mut &b""[..]), None);
        assert!(lines.room() <= KEPT_ROOM, "{}", lines.room());
    }

    #[test]
    fn only_data_lines_carry_data() {
        assert_eq!(data(b"data: {}\r"), Some(&b"{}"[..]));
        assert_eq!(data(b"data:{}"), Some(&b"{}"[..]));
        assert_eq!(data(b"event: ping"), None);
        assert_eq!(data(b""), None);
    }
}
