//! Reads the `agent` terminal's output as the shell's marks and the text
//! between them. A mark is an OSC escape sequence, `ESC ] 6973 ; <token> ;
//! <kind> [; <field>…] BEL`, that the shell's own hooks print (see
//! `shell.rs`); one with another token is not a mark. Every escape
//! sequence is left out of the text, `\r\n` becomes `\n`, and a lone BEL is
//! dropped, so the text is what a program printed without the screen's
//! controls.

use nanode_proto::text::keep_tail;

/// The OSC number of a mark.
const OSC: &[u8] = b"6973;";

/// The longest OSC body kept; the rest of a longer one is skipped.
const MAX_OSC: usize = 4096;

/// What the stream holds, in order.
#[derive(Debug, PartialEq, Eq)]
pub enum Piece {
    /// Printed text.
    Text(Vec<u8>),
    Mark(Mark),
}

/// The shell's marks.
#[derive(Debug, PartialEq, Eq)]
pub enum Mark {
    /// The shell took command `id` from the daemon. `syntax` is bash's
    /// complaint when the command does not parse.
    Ack { id: u64, syntax: Option<String> },
    /// A command starts running (bash's `PS0`).
    Start,
    /// A command ended and the prompt is next: its exit status, and the
    /// daemon's id for it and the value the daemon made for it, when the
    /// daemon sent it.
    Prompt {
        id: Option<u64>,
        nonce: String,
        status: i32,
    },
    /// The prompt is on the screen and the line editor reads keys.
    Ready,
    /// The shell did not take command `id`, and asks for it again once its
    /// next prompt is drawn.
    Again { id: u64 },
    /// The daemon asked, and the shell is at a new prompt since command
    /// `id` (with its value): that command ended without its end mark.
    Unknown { id: u64, nonce: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Normal,
    Esc,
    /// `ESC` and intermediate bytes (`ESC ( B` and the like).
    EscInter,
    Csi,
    Osc,
    OscEsc,
    /// DCS, SOS, PM, APC: skipped to their end.
    Str,
    StrEsc,
}

/// A streaming reader: bytes go in as they are read, pieces come out.
pub struct Parser {
    token: Vec<u8>,
    state: State,
    osc: Vec<u8>,
    /// A `\r` not yet known to start `\r\n`.
    cr: bool,
}

impl Parser {
    pub fn new(token: &str) -> Self {
        Self {
            token: token.as_bytes().to_vec(),
            state: State::Normal,
            osc: Vec::new(),
            cr: false,
        }
    }

    /// Reads `bytes` and appends what they hold to `out`.
    pub fn feed(&mut self, mut bytes: &[u8], out: &mut Vec<Piece>) {
        while let Some(&b) = bytes.first() {
            let plain = match self.state {
                State::Normal => bytes.iter().position(|b| matches!(b, 0x1b | b'\r' | 0x07)),
                _ => Some(0),
            };
            let (run, rest) = bytes.split_at(plain.unwrap_or(bytes.len()));
            if run.is_empty() {
                self.byte(b, out);
                bytes = &bytes[1..];
                continue;
            }
            if std::mem::take(&mut self.cr) && b != b'\n' {
                text(out, b"\r");
            }
            text(out, run);
            bytes = rest;
        }
    }

    /// One byte that is not plain text.
    fn byte(&mut self, b: u8, out: &mut Vec<Piece>) {
        match self.state {
            State::Normal => match b {
                0x1b => self.state = State::Esc,
                b'\r' => {
                    if self.cr {
                        text(out, b"\r");
                    }
                    self.cr = true;
                }
                _ => {}
            },
            State::Esc => self.after_esc(b),
            // An ESC starts a new sequence, as in a terminal: output cut
            // short before a mark must not swallow it.
            State::EscInter => match b {
                0x1b => self.state = State::Esc,
                0x20..=0x2f => {}
                _ => self.state = State::Normal,
            },
            State::Csi => {
                if (0x40..=0x7e).contains(&b) {
                    self.state = State::Normal;
                } else if b == 0x1b {
                    self.state = State::Esc;
                }
            }
            State::Osc => match b {
                0x07 => {
                    self.state = State::Normal;
                    self.end_osc(out);
                }
                0x1b => self.state = State::OscEsc,
                _ => {
                    if self.osc.len() < MAX_OSC {
                        self.osc.push(b);
                    }
                }
            },
            State::OscEsc => {
                self.end_osc(out);
                if b == b'\\' {
                    self.state = State::Normal;
                } else {
                    self.after_esc(b);
                }
            }
            State::Str => match b {
                0x07 => self.state = State::Normal,
                0x1b => self.state = State::StrEsc,
                _ => {}
            },
            State::StrEsc => {
                if b == b'\\' {
                    self.state = State::Normal;
                } else {
                    self.after_esc(b);
                }
            }
        }
    }

    fn after_esc(&mut self, b: u8) {
        self.state = match b {
            b'[' => State::Csi,
            b']' => {
                self.osc.clear();
                State::Osc
            }
            b'P' | b'X' | b'^' | b'_' => State::Str,
            0x1b => State::Esc,
            0x20..=0x2f => State::EscInter,
            _ => State::Normal,
        };
    }

    fn end_osc(&mut self, out: &mut Vec<Piece>) {
        let body = std::mem::take(&mut self.osc);
        let Some(rest) = body.strip_prefix(OSC) else {
            return;
        };
        let Some(rest) = rest
            .strip_prefix(self.token.as_slice())
            .and_then(|r| r.strip_prefix(b";"))
        else {
            return;
        };
        let Ok(rest) = std::str::from_utf8(rest) else {
            return;
        };
        let Some(mark) = parse_mark(rest) else {
            return;
        };
        // A `\r` just before a mark is the line editor's, not output.
        self.cr = false;
        out.push(Piece::Mark(mark));
    }
}

/// `a;<id>[;<syntax>]`, `s`, `p;<id or empty>;<nonce or empty>;<status>`,
/// `r`, `u;<id>;<nonce>`, `w;<id>`.
fn parse_mark(rest: &str) -> Option<Mark> {
    let (kind, rest) = rest.split_once(';').unwrap_or((rest, ""));
    match kind {
        "a" => {
            let mut parts = rest.splitn(2, ';');
            let id = parts.next()?.parse().ok()?;
            let syntax = parts.next().map(str::to_owned).filter(|s| !s.is_empty());
            Some(Mark::Ack { id, syntax })
        }
        "s" => Some(Mark::Start),
        "p" => {
            let mut parts = rest.splitn(3, ';');
            let id = parts.next()?;
            let id = if id.is_empty() {
                None
            } else {
                Some(id.parse().ok()?)
            };
            let nonce = parts.next()?.to_owned();
            let status = parts.next()?.parse().ok()?;
            Some(Mark::Prompt { id, nonce, status })
        }
        "r" => Some(Mark::Ready),
        "w" => Some(Mark::Again {
            id: rest.parse().ok()?,
        }),
        "u" => {
            let (id, nonce) = rest.split_once(';')?;
            Some(Mark::Unknown {
                id: id.parse().ok()?,
                nonce: nonce.to_owned(),
            })
        }
        _ => None,
    }
}

fn text(out: &mut Vec<Piece>, bytes: &[u8]) {
    if let Some(Piece::Text(t)) = out.last_mut() {
        t.extend_from_slice(bytes);
    } else {
        out.push(Piece::Text(bytes.to_vec()));
    }
}

/// Turns bytes read in pieces into UTF-8 text: a character split between
/// two reads is kept whole, and bytes that are not UTF-8 become U+FFFD.
#[derive(Default)]
pub struct Utf8 {
    pending: Vec<u8>,
}

impl Utf8 {
    pub fn push(&mut self, bytes: &[u8]) -> String {
        let mut joined = std::mem::take(&mut self.pending);
        let mut rest = bytes;
        if !joined.is_empty() {
            joined.extend_from_slice(bytes);
            rest = &joined;
        }
        let mut out = String::with_capacity(rest.len());
        loop {
            match std::str::from_utf8(rest) {
                Ok(s) => {
                    out.push_str(s);
                    rest = &[];
                    break;
                }
                Err(e) => {
                    let (good, bad) = rest.split_at(e.valid_up_to());
                    out.push_str(std::str::from_utf8(good).unwrap_or_default());
                    match e.error_len() {
                        Some(n) => {
                            out.push(char::REPLACEMENT_CHARACTER);
                            rest = &bad[n..];
                        }
                        // An incomplete character at the end: wait for more.
                        None => {
                            rest = bad;
                            break;
                        }
                    }
                }
            }
        }
        self.pending = rest.to_vec();
        out
    }

    /// What is left at the end, as text.
    pub fn finish(&mut self) -> String {
        let rest = std::mem::take(&mut self.pending);
        String::from_utf8_lossy(&rest).into_owned()
    }
}

/// The last `limit` bytes of a text, cut at a character boundary.
pub struct Tail {
    limit: usize,
    text: String,
    /// Every byte pushed.
    pub total: u64,
}

impl Tail {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            text: String::new(),
            total: 0,
        }
    }

    pub fn push(&mut self, s: &str) {
        self.total += s.len() as u64;
        self.text.push_str(s);
        // Not at every push: each cut moves all that is kept.
        if self.text.len() > self.limit * 2 {
            keep_tail(&mut self.text, self.limit);
        }
    }

    /// The kept text, for a test.
    #[cfg(test)]
    pub fn clone_text(&self) -> String {
        self.text.clone()
    }

    /// Whether the text is empty or ends a line.
    pub fn ends_with_newline(&self) -> bool {
        self.text.is_empty() || self.text.ends_with('\n')
    }

    /// The kept text and whether anything was cut from its front.
    pub fn take(&mut self) -> (String, bool) {
        keep_tail(&mut self.text, self.limit);
        let text = std::mem::take(&mut self.text);
        let truncated = (text.len() as u64) < self.total;
        (text, truncated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(token: &str, chunks: &[&[u8]]) -> Vec<Piece> {
        let mut p = Parser::new(token);
        let mut out = Vec::new();
        for c in chunks {
            p.feed(c, &mut out);
        }
        // Text pieces of separate feeds are joined for comparison.
        let mut joined: Vec<Piece> = Vec::new();
        for piece in out {
            match (joined.last_mut(), piece) {
                (Some(Piece::Text(a)), Piece::Text(b)) => a.extend(b),
                (_, piece) => joined.push(piece),
            }
        }
        joined
    }

    fn t(s: &str) -> Piece {
        Piece::Text(s.as_bytes().to_vec())
    }

    #[test]
    fn one_command_as_bash_prints_it() {
        let stream: &[u8] = b"\r\x1b[K\r\x1b]6973;TOK;a;1\x07$ echo hi\r\n\x1b[?2004l\r\x1b]6973;TOK;s\x07hi\r\n\x1b]6973;TOK;p;1;n1;0\x07\x1b]6973;TOK;r\x07\x1b[?2004h$ ";
        assert_eq!(
            parse("TOK", &[stream]),
            vec![
                // The line editor's redraw; nobody reads it.
                t("\r"),
                Piece::Mark(Mark::Ack { id: 1, syntax: None }),
                t("$ echo hi\n"),
                Piece::Mark(Mark::Start),
                t("hi\n"),
                Piece::Mark(Mark::Prompt {
                    id: Some(1),
                    nonce: "n1".to_owned(),
                    status: 0
                }),
                Piece::Mark(Mark::Ready),
                t("$ "),
            ]
        );
    }

    #[test]
    fn marks_split_across_reads_are_found() {
        let stream: &[u8] = b"x\x1b]6973;TOK;p;12;f00d;130\x07y";
        for cut in 0..stream.len() {
            let (a, b) = stream.split_at(cut);
            assert_eq!(
                parse("TOK", &[a, b]),
                vec![
                    t("x"),
                    Piece::Mark(Mark::Prompt {
                        id: Some(12),
                        nonce: "f00d".to_owned(),
                        status: 130
                    }),
                    t("y")
                ],
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn a_mark_with_another_token_is_text_left_out() {
        assert_eq!(
            parse(
                "TOK",
                &[b"a\x1b]6973;OTHER;p;1;n;0\x07b\x1b]6973;TOK;p;;;0\x1b\\c"]
            ),
            vec![
                t("ab"),
                Piece::Mark(Mark::Prompt {
                    id: None,
                    nonce: String::new(),
                    status: 0
                }),
                t("c")
            ]
        );
        // Printed as plain text (no escape), it is just text.
        assert_eq!(
            parse("TOK", &[b"]6973;TOK;p;1;n;0"]),
            vec![t("]6973;TOK;p;1;n;0")]
        );
    }

    #[test]
    fn escapes_go_and_line_ends_become_newlines() {
        assert_eq!(
            parse(
                "T",
                &[
                    b"\x1b[1;31mred\x1b[0m\r\n\x1b]0;title\x07bar\r\x1b(B50%\r",
                    b"\n\x07\x1bPq#0\x1b\\end"
                ]
            ),
            vec![t("red\nbar\r50%\nend")]
        );
    }

    #[test]
    fn an_escape_cut_short_does_not_swallow_the_next_mark() {
        // Output that ends in ESC and an intermediate byte, or in an
        // unfinished CSI: the ESC of the mark starts a new sequence, as in
        // a terminal.
        for cut in [&b"\x1b("[..], b"\x1b#", b"\x1b ( ", b"\x1b[", b"\x1b[1;"] {
            let stream = [b"x".as_slice(), cut, b"\x1b]6973;TOK;p;3;n;0\x07y"].concat();
            assert_eq!(
                parse("TOK", &[&stream]),
                vec![
                    t("x"),
                    Piece::Mark(Mark::Prompt {
                        id: Some(3),
                        nonce: "n".to_owned(),
                        status: 0
                    }),
                    t("y")
                ],
                "{cut:?}"
            );
        }
    }

    #[test]
    fn an_unknown_end_carries_the_id_and_the_value() {
        assert_eq!(
            parse("T", &[b"\x1b]6973;T;u;5;ab12\x07\x1b]6973;T;u;;\x07"]),
            vec![Piece::Mark(Mark::Unknown {
                id: 5,
                nonce: "ab12".to_owned()
            })]
        );
    }

    #[test]
    fn an_ack_carries_the_syntax_complaint() {
        assert_eq!(
            parse(
                "T",
                &[b"\x1b]6973;T;a;4;bash: -c: line 1: syntax error; near `then'\x07"]
            ),
            vec![Piece::Mark(Mark::Ack {
                id: 4,
                syntax: Some("bash: -c: line 1: syntax error; near `then'".to_owned())
            })]
        );
    }

    #[test]
    fn utf8_split_between_reads_stays_whole() {
        let mut u = Utf8::default();
        let bytes = "é€".as_bytes();
        assert_eq!(u.push(&bytes[..1]), "");
        assert_eq!(u.push(&bytes[1..3]), "é");
        assert_eq!(u.push(&bytes[3..]), "€");
        assert_eq!(u.push(b"a\xffb"), "a\u{fffd}b");
        assert_eq!(u.push(b"\xe2"), "");
        assert_eq!(u.finish(), "\u{fffd}");
    }

    #[test]
    fn the_tail_keeps_the_last_bytes() {
        let mut tail = Tail::new(4);
        for _ in 0..10 {
            tail.push("ab");
        }
        tail.push("é");
        assert_eq!(tail.total, 22);
        assert_eq!(tail.take(), ("abé".to_owned(), true));
        let mut short = Tail::new(10);
        short.push("hi");
        assert_eq!(short.take(), ("hi".to_owned(), false));
    }
}
