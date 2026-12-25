//! The ref-update commands at the head of a `git-receive-pack` request, and
//! the `report-status` answer that rejects them.
//!
//! The head is a run of pkt-lines (four hex digits of length, counting
//! themselves, then the payload) ending at the first flush-pkt (`0000`):
//!
//! ```text
//! *shallow   "shallow" SP oid
//! command    old-oid SP new-oid SP refname [NUL capabilities]   (first line)
//! *command   old-oid SP new-oid SP refname                      (others)
//! flush-pkt
//! ```
//!
//! The pack follows and is never read here. The reader is fed bytes as
//! they arrive and keeps at most [`MAX_HEAD`] of them; anything malformed,
//! oversized or unexpected is an error, never a panic and never a guess. It
//! refuses more than git's own reader would: signed pushes (`push-cert`),
//! empty packets, and ref names `git check-ref-format` would reject.

/// The longest pkt-line, length prefix included (git's `LARGE_PACKET_MAX`).
pub(super) const MAX_PKT: usize = 65520;
/// The most bytes of head kept before giving up.
pub(super) const MAX_HEAD: usize = 1 << 20;
/// The most commands in one push.
pub(super) const MAX_COMMANDS: usize = 10_000;

/// One ref update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Command {
    /// The ref's old object id, lower-case hex; all zeros for a create.
    pub old: String,
    /// The new object id, lower-case hex; all zeros for a delete.
    pub new: String,
    /// The full ref name, as sent.
    pub refname: String,
}

/// Why a head was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(super) enum PktError {
    /// The length prefix is not four hex digits, or is 1 to 3.
    #[error("malformed pkt-line length")]
    BadLength,
    /// A pkt-line longer than git allows.
    #[error("pkt-line too long")]
    TooLong,
    /// A pkt-line with no payload.
    #[error("empty pkt-line")]
    Empty,
    /// A line that is not `old new ref` or `shallow oid`.
    #[error("malformed ref-update command")]
    BadCommand,
    /// A ref name git would refuse.
    #[error("invalid ref name")]
    BadRef,
    /// A signed push, which the proxy does not read.
    #[error("signed pushes are not supported")]
    PushCert,
    /// More than [`MAX_HEAD`] bytes without the closing flush-pkt.
    #[error("ref-update commands too large")]
    TooLarge,
    /// More than [`MAX_COMMANDS`] commands.
    #[error("too many ref-update commands")]
    TooMany,
}

/// Reads the head incrementally.
#[derive(Debug, Default)]
pub(super) struct CommandReader {
    buf: Vec<u8>,
    pos: usize,
    commands: Vec<Command>,
    capabilities: Vec<String>,
    done: bool,
}

impl CommandReader {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Take more bytes. `Ok(true)` once the closing flush-pkt has been read;
    /// bytes after it are ignored.
    pub(super) fn feed(&mut self, mut data: &[u8]) -> Result<bool, PktError> {
        while !self.done && !data.is_empty() {
            let room = MAX_HEAD - self.buf.len();
            if room == 0 {
                return Err(PktError::TooLarge);
            }
            let take = room.min(data.len());
            self.buf.extend_from_slice(&data[..take]);
            data = &data[take..];
            self.parse()?;
        }
        Ok(self.done)
    }

    /// Whether the closing flush-pkt has been read.
    pub(super) fn is_done(&self) -> bool {
        self.done
    }

    /// The commands read.
    pub(super) fn commands(&self) -> &[Command] {
        &self.commands
    }

    /// Whether any command line asked for `cap`.
    pub(super) fn has_capability(&self, cap: &str) -> bool {
        self.capabilities.iter().any(|c| c == cap)
    }

    fn parse(&mut self) -> Result<(), PktError> {
        while !self.done {
            let rest = &self.buf[self.pos..];
            if rest.len() < 4 {
                return Ok(());
            }
            let len = pkt_len(&rest[..4])?;
            if len == 0 {
                self.done = true;
                self.pos += 4;
                // Only the head is kept; the rest of the buffer is pack.
                self.buf.truncate(self.pos);
                return Ok(());
            }
            if len < 4 {
                return Err(PktError::BadLength);
            }
            if len == 4 {
                return Err(PktError::Empty);
            }
            if len > MAX_PKT {
                return Err(PktError::TooLong);
            }
            if rest.len() < len {
                return Ok(());
            }
            let payload = rest[4..len].to_vec();
            self.pos += len;
            self.line(&payload)?;
        }
        Ok(())
    }

    fn line(&mut self, payload: &[u8]) -> Result<(), PktError> {
        let payload = payload.strip_suffix(b"\n").unwrap_or(payload);
        if let Some(oid) = payload.strip_prefix(b"shallow ") {
            if !self.commands.is_empty() {
                return Err(PktError::BadCommand);
            }
            parse_oid(oid).ok_or(PktError::BadCommand)?;
            return Ok(());
        }
        if payload.starts_with(b"push-cert") {
            return Err(PktError::PushCert);
        }
        let (command, caps) = match payload.iter().position(|&b| b == 0) {
            Some(i) => (&payload[..i], Some(&payload[i + 1..])),
            None => (payload, None),
        };
        if let Some(caps) = caps {
            let caps = std::str::from_utf8(caps).map_err(|_| PktError::BadCommand)?;
            self.capabilities
                .extend(caps.split(' ').filter(|c| !c.is_empty()).map(str::to_owned));
        }
        if self.commands.len() >= MAX_COMMANDS {
            return Err(PktError::TooMany);
        }
        self.commands.push(parse_command(command)?);
        Ok(())
    }
}

/// The length a pkt-line begins with: four hex digits and nothing else.
pub(super) fn pkt_len(prefix: &[u8]) -> Result<usize, PktError> {
    let mut n = 0usize;
    for &b in prefix {
        let digit = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return Err(PktError::BadLength),
        };
        n = n * 16 + usize::from(digit);
    }
    Ok(n)
}

/// A 40- or 64-digit hex object id, lower-cased.
fn parse_oid(text: &[u8]) -> Option<String> {
    if (text.len() == 40 || text.len() == 64) && text.iter().all(u8::is_ascii_hexdigit) {
        Some(String::from_utf8_lossy(text).to_ascii_lowercase())
    } else {
        None
    }
}

fn parse_command(line: &[u8]) -> Result<Command, PktError> {
    let mut parts = line.splitn(3, |&b| b == b' ');
    let (Some(old), Some(new), Some(refname)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(PktError::BadCommand);
    };
    let old = parse_oid(old).ok_or(PktError::BadCommand)?;
    let new = parse_oid(new).ok_or(PktError::BadCommand)?;
    if old.len() != new.len() {
        return Err(PktError::BadCommand);
    }
    let refname = std::str::from_utf8(refname).map_err(|_| PktError::BadRef)?;
    if !valid_refname(refname) {
        return Err(PktError::BadRef);
    }
    Ok(Command {
        old,
        new,
        refname: refname.to_owned(),
    })
}

/// `git check-ref-format`'s rules for a full ref name, applied strictly:
/// under `refs/`, no empty, dot-led or `.lock` component, no `..` or `@{`,
/// no control character, space or any of `~^:?*[\`, not ending in `.`.
pub(super) fn valid_refname(name: &str) -> bool {
    name.len() <= 4096
        && name.starts_with("refs/")
        && !name.ends_with('.')
        && !name.contains("..")
        && !name.contains("@{")
        && name != "@"
        && name
            .bytes()
            .all(|b| b > 0x20 && b != 0x7f && !matches!(b, b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\'))
        && name
            .split('/')
            .all(|c| !c.is_empty() && !c.starts_with('.') && !c.ends_with(".lock"))
}

/// One pkt-line holding `data`.
pub(super) fn pkt(data: &[u8]) -> Vec<u8> {
    let mut out = format!("{:04x}", data.len() + 4).into_bytes();
    out.extend_from_slice(data);
    out
}

/// Why a whole push is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refusal<'a> {
    /// An update of the default branch, named here, lacks an approval.
    ApprovalRequired(&'a str),
    /// An update of a ref outside `refs/heads/`.
    RefNotAllowed,
}

impl Refusal<'_> {
    /// The `ng` line for `refname`, without the pkt-line length prefix.
    pub(super) fn status_line(self, refname: &str) -> String {
        match self {
            Self::ApprovalRequired(branch) => {
                nanode_proto::codes::approval_required_status_line(refname, branch)
            }
            Self::RefNotAllowed => format!(
                "ng {refname} {}: only branches can be pushed",
                nanode_proto::codes::REF_NOT_ALLOWED
            ),
        }
    }
}

/// The `report-status` answer rejecting every command for `refusal`,
/// framed in side-band 1 when the client asked for side-band.
pub(super) fn rejection(commands: &[Command], refusal: Refusal<'_>, side_band: SideBand) -> Vec<u8> {
    let mut report = pkt(b"unpack ok\n");
    for c in commands {
        let line = refusal.status_line(&c.refname);
        report.extend(pkt(format!("{line}\n").as_bytes()));
    }
    report.extend_from_slice(b"0000");
    let max = match side_band {
        SideBand::None => return report,
        SideBand::Small => 1000 - 5,
        SideBand::Large => MAX_PKT - 5,
    };
    let mut out = Vec::with_capacity(report.len() + 16);
    for chunk in report.chunks(max) {
        let mut band = Vec::with_capacity(chunk.len() + 1);
        band.push(1u8);
        band.extend_from_slice(chunk);
        out.extend(pkt(&band));
    }
    out.extend_from_slice(b"0000");
    out
}

/// Which side-band the client asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SideBand {
    /// None: the report is sent bare.
    None,
    /// `side-band`: packets of at most 1000 bytes.
    Small,
    /// `side-band-64k`.
    Large,
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "1111111111111111111111111111111111111111";
    const B: &str = "2222222222222222222222222222222222222222";
    const Z: &str = "0000000000000000000000000000000000000000";

    fn head(lines: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        for l in lines {
            out.extend(pkt(l.as_bytes()));
        }
        out.extend_from_slice(b"0000");
        out
    }

    fn read_all(bytes: &[u8]) -> Result<CommandReader, PktError> {
        let mut r = CommandReader::new();
        r.feed(bytes)?;
        Ok(r)
    }

    #[test]
    fn reads_commands_and_capabilities() {
        let mut bytes = head(&[
            &format!("shallow {A}"),
            &format!("{A} {B} refs/heads/main\0report-status side-band-64k agent=git/2.43.0"),
            &format!("{Z} {B} refs/heads/feature\n"),
            &format!("{B} {Z} refs/tags/v1"),
        ]);
        bytes.extend_from_slice(b"PACK\x00\x00\x00\x02 pack bytes follow");
        let r = read_all(&bytes).unwrap();
        assert!(r.is_done());
        let refs: Vec<_> = r.commands().iter().map(|c| c.refname.as_str()).collect();
        assert_eq!(refs, ["refs/heads/main", "refs/heads/feature", "refs/tags/v1"]);
        assert_eq!(r.commands()[1].old, Z);
        assert!(r.has_capability("report-status"));
        assert!(r.has_capability("side-band-64k"));
        assert!(!r.has_capability("report-status-v2"));
        assert!(r.buf.len() < bytes.len(), "pack bytes were kept");
    }

    #[test]
    fn same_result_however_the_bytes_are_split() {
        let bytes = head(&[
            &format!("{A} {B} refs/heads/main\0report-status"),
            &format!("{Z} {B} refs/heads/x"),
        ]);
        let whole = read_all(&bytes).unwrap();
        for split in 0..bytes.len() {
            let mut r = CommandReader::new();
            assert!(!r.feed(&bytes[..split]).unwrap(), "done early at {split}");
            assert!(r.feed(&bytes[split..]).unwrap());
            assert_eq!(r.commands(), whole.commands());
        }
        let mut r = CommandReader::new();
        for b in &bytes {
            r.feed(std::slice::from_ref(b)).unwrap();
        }
        assert_eq!(r.commands(), whole.commands());
    }

    #[test]
    fn sha256_and_upper_case_ids() {
        let a = "a".repeat(64);
        let b = "B".repeat(64);
        let r = read_all(&head(&[&format!("{a} {b} refs/heads/main")])).unwrap();
        assert_eq!(r.commands()[0].new, "b".repeat(64));
        // Mixed lengths are refused.
        assert_eq!(
            read_all(&head(&[&format!("{A} {b} refs/heads/main")])).unwrap_err(),
            PktError::BadCommand
        );
    }

    #[test]
    fn malformed_input_is_refused() {
        let cmd = format!("{A} {B} refs/heads/main");
        let cases: Vec<(Vec<u8>, PktError)> = vec![
            (b"zzzz".to_vec(), PktError::BadLength),
            (b"00g0".to_vec(), PktError::BadLength),
            (b"0001".to_vec(), PktError::BadLength),
            (b"0002".to_vec(), PktError::BadLength),
            (b"0003".to_vec(), PktError::BadLength),
            (b"0004".to_vec(), PktError::Empty),
            (b"fff1".to_vec(), PktError::TooLong),
            (b"ffff".to_vec(), PktError::TooLong),
            (head(&["hello"]), PktError::BadCommand),
            (head(&[&format!("{A} {B}")]), PktError::BadCommand),
            (
                head(&[&format!("{A}  {B} refs/heads/main")]),
                PktError::BadCommand,
            ),
            (
                head(&[&format!("{} {B} refs/heads/main", &A[..39])]),
                PktError::BadCommand,
            ),
            (
                head(&[&format!("{A} {B} refs/heads/main"), &format!("shallow {A}")]),
                PktError::BadCommand,
            ),
            (head(&["shallow nothex"]), PktError::BadCommand),
            (head(&["push-cert\0report-status"]), PktError::PushCert),
            (
                [pkt(&[cmd.as_bytes(), b"\0\xff"].concat()), b"0000".to_vec()].concat(),
                PktError::BadCommand,
            ),
            (
                head(&[&format!("{A} {B} refs/heads/{}", "x".repeat(5000))]),
                PktError::BadRef,
            ),
            (head(&[&format!("{A} {B} HEAD")]), PktError::BadRef),
            (head(&[&format!("{A} {B} refs/heads/../main")]), PktError::BadRef),
            (head(&[&format!("{A} {B} refs/heads//main")]), PktError::BadRef),
            (head(&[&format!("{A} {B} refs/heads/main ")]), PktError::BadRef),
            (head(&[&format!("{A} {B} refs/heads/main\nx")]), PktError::BadRef),
            (head(&[&format!("{A} {B} refs/heads/ma\tin")]), PktError::BadRef),
            (
                head(&[&format!("{A} {B} refs/heads/main.lock")]),
                PktError::BadRef,
            ),
            (head(&[&format!("{A} {B} refs/heads/.main")]), PktError::BadRef),
            (head(&[&format!("{A} {B} refs/heads/main.")]), PktError::BadRef),
            (head(&[&format!("{A} {B} refs/heads/m@{{1}}")]), PktError::BadRef),
            (head(&[&format!("{A} {B} refs/heads/a:b")]), PktError::BadRef),
            (head(&[&format!("{A} {B} refs/heads/")]), PktError::BadRef),
        ];
        for (bytes, want) in cases {
            assert_eq!(
                read_all(&bytes).unwrap_err(),
                want,
                "{:?}",
                String::from_utf8_lossy(&bytes)
            );
        }
    }

    #[test]
    fn truncated_input_is_not_done() {
        let bytes = head(&[&format!("{A} {B} refs/heads/main")]);
        let r = read_all(&bytes[..bytes.len() - 1]).unwrap();
        assert!(!r.is_done());
        assert!(!read_all(b"").unwrap().is_done());
        assert!(!read_all(b"00").unwrap().is_done());
    }

    #[test]
    fn oversized_input_is_refused_without_buffering_it() {
        // Valid lines forever, never a flush.
        let line = pkt(format!("{Z} {B} refs/heads/{}", "x".repeat(4000)).as_bytes());
        let mut r = CommandReader::new();
        let mut err = None;
        for _ in 0..400 {
            if let Err(e) = r.feed(&line) {
                err = Some(e);
                break;
            }
        }
        assert_eq!(err, Some(PktError::TooLarge));
        assert!(r.buf.len() <= MAX_HEAD);

        // A huge declared length is refused before its payload arrives.
        let mut r = CommandReader::new();
        assert_eq!(r.feed(b"ffff").unwrap_err(), PktError::TooLong);

        let many: Vec<String> = (0..=MAX_COMMANDS)
            .map(|i| format!("{Z} {B} refs/heads/b{i}"))
            .collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        let mut r = CommandReader::new();
        let e = r.feed(&head(&refs)).unwrap_err();
        assert!(matches!(e, PktError::TooMany | PktError::TooLarge), "{e:?}");
    }

    #[test]
    fn random_bytes_never_panic() {
        // A fixed-seed generator keeps the test repeatable.
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..5000 {
            let len = (next() % 300) as usize;
            let mut bytes: Vec<u8> = (0..len).map(|_| (next() % 256) as u8).collect();
            // Often start with a plausible length so the parser goes deeper.
            if next() % 2 == 0 && bytes.len() > 4 {
                let l = format!("{:04x}", (next() % 120) as usize);
                bytes[..4].copy_from_slice(l.as_bytes());
            }
            let mut r = CommandReader::new();
            let _ = r.feed(&bytes);
        }
    }

    #[test]
    fn rejection_without_side_band() {
        let r = read_all(&head(&[
            &format!("{A} {B} refs/heads/main\0report-status"),
            &format!("{Z} {B} refs/heads/f"),
        ]))
        .unwrap();
        let out = rejection(r.commands(), Refusal::ApprovalRequired("main"), SideBand::None);
        let expected = [
            pkt(b"unpack ok\n"),
            pkt(b"ng refs/heads/main approval_required: pushing to main needs approval (push_default_branch)\n"),
            pkt(b"ng refs/heads/f approval_required: pushing to main needs approval (push_default_branch)\n"),
            b"0000".to_vec(),
        ]
        .concat();
        assert_eq!(out, expected);
        let out = rejection(r.commands(), Refusal::RefNotAllowed, SideBand::None);
        let expected = [
            pkt(b"unpack ok\n"),
            pkt(b"ng refs/heads/main ref_not_allowed: only branches can be pushed\n"),
            pkt(b"ng refs/heads/f ref_not_allowed: only branches can be pushed\n"),
            b"0000".to_vec(),
        ]
        .concat();
        assert_eq!(out, expected);
    }

    #[test]
    fn rejection_in_side_band() {
        let commands: Vec<Command> = (0..30)
            .map(|i| Command {
                old: A.into(),
                new: B.into(),
                refname: format!("refs/heads/branch-{i}"),
            })
            .collect();
        let refusal = Refusal::ApprovalRequired("main");
        let bare = rejection(&commands, refusal, SideBand::None);
        for (band, max) in [(SideBand::Small, 1000), (SideBand::Large, MAX_PKT)] {
            let out = rejection(&commands, refusal, band);
            // Unwrap the side-band packets and compare with the bare report.
            let mut pos = 0;
            let mut inner = Vec::new();
            loop {
                let len = pkt_len(&out[pos..pos + 4]).unwrap();
                if len == 0 {
                    break;
                }
                assert!(len <= max);
                assert_eq!(out[pos + 4], 1);
                inner.extend_from_slice(&out[pos + 5..pos + len]);
                pos += len;
            }
            assert_eq!(pos + 4, out.len());
            assert_eq!(inner, bare);
        }
    }
}
