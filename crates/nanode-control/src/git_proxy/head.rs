//! The head of a `git-receive-pack` body, read from the bytes as they
//! arrive, plain or gzip. The raw bytes read so far are kept so that they
//! can be sent upstream unchanged, followed by the rest of the body; the
//! pack itself is never held.

use std::io::Write;

use bytes::Bytes;
use flate2::write::GzDecoder;

use super::pktline::{Command, CommandReader, MAX_HEAD, PktError, SideBand};

/// The most raw bytes kept before the head is complete. Above
/// [`MAX_HEAD`] to allow for gzip's framing, which a client can pad.
pub(super) const MAX_RAW: usize = MAX_HEAD + (1 << 20);

/// Compressed bytes handed to the decoder at a time, so that it stops soon
/// after the head is complete.
const GZIP_STEP: usize = 1024;

/// Why a head could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(super) enum HeadError {
    /// The pkt-lines are malformed or refused.
    #[error(transparent)]
    Pkt(#[from] PktError),
    /// The gzip framing is malformed, or ended before the head did.
    #[error("malformed gzip body")]
    Gzip,
    /// The body ended before the closing flush-pkt.
    #[error("body ended before the ref-update commands did")]
    Truncated,
    /// Too many raw bytes without a complete head.
    #[error("ref-update commands too large")]
    TooLarge,
}

/// The decoded head and the raw bytes it came from.
#[derive(Debug)]
pub(super) struct Head {
    /// The ref updates.
    pub commands: Vec<Command>,
    /// Whether the client asked for `report-status` or `report-status-v2`.
    pub report_status: bool,
    /// Which side-band the client asked for.
    pub side_band: SideBand,
    /// The raw bytes read, to send first.
    pub prefix: Vec<Bytes>,
}

/// Collects decoded bytes into the command reader and stops taking them
/// once the head is complete.
struct Sink {
    reader: CommandReader,
    error: Option<PktError>,
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.reader.is_done() {
            // Stops the decoder: nothing after the head is needed.
            return Err(std::io::Error::other("head complete"));
        }
        match self.reader.feed(buf) {
            Ok(_) => Ok(buf.len()),
            Err(e) => {
                self.error = Some(e);
                Err(std::io::Error::other("bad head"))
            }
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

enum Decoder {
    Plain(CommandReader),
    Gzip(Box<GzDecoder<Sink>>),
}

/// Reads a head chunk by chunk.
pub(super) struct HeadReader {
    decoder: Decoder,
    prefix: Vec<Bytes>,
    raw_len: usize,
}

impl HeadReader {
    /// A reader for a plain body, or a gzip one.
    pub(super) fn new(gzip: bool) -> Self {
        let decoder = if gzip {
            Decoder::Gzip(Box::new(GzDecoder::new(Sink {
                reader: CommandReader::new(),
                error: None,
            })))
        } else {
            Decoder::Plain(CommandReader::new())
        };
        Self {
            decoder,
            prefix: Vec::new(),
            raw_len: 0,
        }
    }

    fn reader(&self) -> &CommandReader {
        match &self.decoder {
            Decoder::Plain(r) => r,
            Decoder::Gzip(d) => &d.get_ref().reader,
        }
    }

    /// Take the next raw chunk. `Ok(true)` once the head is complete; the
    /// chunk is kept either way.
    pub(super) fn push(&mut self, chunk: Bytes) -> Result<bool, HeadError> {
        if self.reader().is_done() {
            return Ok(true);
        }
        self.raw_len += chunk.len();
        let done = match &mut self.decoder {
            Decoder::Plain(r) => r.feed(&chunk)?,
            Decoder::Gzip(d) => feed_gzip(d, &chunk)?,
        };
        self.prefix.push(chunk);
        if !done && self.raw_len > MAX_RAW {
            return Err(HeadError::TooLarge);
        }
        Ok(done)
    }

    /// The body has ended: the head, or why there is none.
    pub(super) fn finish(self) -> Result<Head, HeadError> {
        if !self.reader().is_done() {
            return Err(HeadError::Truncated);
        }
        let reader = self.reader();
        let side_band = if reader.has_capability("side-band-64k") {
            SideBand::Large
        } else if reader.has_capability("side-band") {
            SideBand::Small
        } else {
            SideBand::None
        };
        Ok(Head {
            commands: reader.commands().to_vec(),
            report_status: reader.has_capability("report-status")
                || reader.has_capability("report-status-v2"),
            side_band,
            prefix: self.prefix,
        })
    }
}

fn feed_gzip(d: &mut GzDecoder<Sink>, mut data: &[u8]) -> Result<bool, HeadError> {
    let failed = |d: &mut GzDecoder<Sink>| -> HeadError {
        let sink = d.get_mut();
        match sink.error.take() {
            Some(e) => HeadError::Pkt(e),
            None => HeadError::Gzip,
        }
    };
    while !data.is_empty() {
        let step = &data[..data.len().min(GZIP_STEP)];
        let wrote = d.write(step).and_then(|n| d.flush().map(|()| n));
        if d.get_ref().reader.is_done() {
            return Ok(true);
        }
        match wrote {
            // The gzip member ended with the head incomplete.
            Ok(0) => return Err(HeadError::Gzip),
            Ok(n) => data = &data[n..],
            Err(_) => return Err(failed(d)),
        }
    }
    Ok(d.get_ref().reader.is_done())
}

#[cfg(test)]
mod tests {
    use flate2::Compression;
    use flate2::write::GzEncoder;

    use super::super::pktline::pkt;
    use super::*;

    const A: &str = "1111111111111111111111111111111111111111";
    const B: &str = "2222222222222222222222222222222222222222";

    fn body() -> Vec<u8> {
        let mut out = pkt(format!("{A} {B} refs/heads/main\0report-status side-band-64k").as_bytes());
        out.extend(pkt(format!("{A} {B} refs/heads/other").as_bytes()));
        out.extend_from_slice(b"0000PACK");
        out.extend(std::iter::repeat_n(7u8, 100_000));
        out
    }

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut e = GzEncoder::new(Vec::new(), Compression::default());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    fn read(gz: bool, raw: &[u8], chunk: usize) -> Result<Head, HeadError> {
        let mut h = HeadReader::new(gz);
        for c in raw.chunks(chunk) {
            if h.push(Bytes::copy_from_slice(c))? {
                break;
            }
        }
        h.finish()
    }

    #[test]
    fn plain_and_gzip_agree_whatever_the_chunking() {
        let plain = body();
        let zipped = gzip(&plain);
        let head_len = plain.windows(8).position(|w| w == b"0000PACK").unwrap() + 4;
        for chunk in [1, 3, 7, 100, 4096, 1 << 20] {
            for (gz, raw) in [(false, &plain), (true, &zipped)] {
                let head = read(gz, raw, chunk).unwrap();
                let refs: Vec<_> = head.commands.iter().map(|c| c.refname.as_str()).collect();
                assert_eq!(refs, ["refs/heads/main", "refs/heads/other"]);
                assert!(head.report_status);
                assert_eq!(head.side_band, SideBand::Large);
                // The prefix is a prefix of the raw body; a plain one stops
                // within a chunk of the head. (A compressed head can end
                // anywhere in its deflate block.)
                let prefix: Vec<u8> = head.prefix.concat();
                assert!(raw.starts_with(&prefix));
                if !gz {
                    assert!(prefix.len() < head_len + chunk, "{} at {chunk}", prefix.len());
                }
            }
        }
    }

    #[test]
    fn truncated_bodies_are_refused() {
        let plain = body();
        let head_len = plain.windows(8).position(|w| w == b"0000PACK").unwrap();
        assert_eq!(
            read(false, &plain[..head_len], 10).unwrap_err(),
            HeadError::Truncated
        );
        assert_eq!(read(false, b"", 10).unwrap_err(), HeadError::Truncated);
        let zipped = gzip(&plain[..head_len]);
        assert_eq!(read(true, &zipped, 10).unwrap_err(), HeadError::Truncated);
        let zipped = gzip(&plain);
        assert_eq!(read(true, &zipped[..20], 10).unwrap_err(), HeadError::Truncated);
    }

    #[test]
    fn bad_gzip_is_refused() {
        assert_eq!(read(true, &body(), 64).unwrap_err(), HeadError::Gzip);
        let mut zipped = gzip(&body());
        zipped[12] ^= 0xff;
        zipped[13] ^= 0xff;
        assert!(read(true, &zipped, 64).is_err());
        let mut bad_lines = pkt(b"not a command");
        bad_lines.extend_from_slice(b"0000");
        assert_eq!(
            read(true, &gzip(&bad_lines), 64).unwrap_err(),
            HeadError::Pkt(PktError::BadCommand)
        );
    }

    #[test]
    fn a_head_split_over_two_gzip_members_is_refused() {
        let plain = body();
        let mut two = gzip(&plain[..30]);
        two.extend(gzip(&plain[30..]));
        assert_eq!(read(true, &two, 4096).unwrap_err(), HeadError::Gzip);
    }

    #[test]
    fn gzip_bombs_stop_at_the_head_limit() {
        // 4 MiB of valid commands without a flush, compressed to little.
        let line = pkt(format!("{A} {B} refs/heads/{}", "x".repeat(4000)).as_bytes());
        let mut e = GzEncoder::new(Vec::new(), Compression::best());
        for _ in 0..1000 {
            e.write_all(&line).unwrap();
        }
        let zipped = e.finish().unwrap();
        assert!(zipped.len() < 64 << 10);
        let started = std::time::Instant::now();
        let err = read(true, &zipped, 1 << 16).unwrap_err();
        assert_eq!(err, HeadError::Pkt(PktError::TooLarge));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn padding_without_a_head_stops_at_the_raw_limit() {
        // A gzip header whose file name never ends.
        let mut raw = vec![0x1f, 0x8b, 8, 0x08, 0, 0, 0, 0, 0, 0xff];
        raw.extend(std::iter::repeat_n(b'a', MAX_RAW + 10));
        let err = read(true, &raw, 1 << 16).unwrap_err();
        assert!(matches!(err, HeadError::TooLarge | HeadError::Gzip), "{err:?}");
        let mut h = HeadReader::new(true);
        let mut kept = 0;
        for c in raw.chunks(1 << 16) {
            kept += c.len();
            if h.push(Bytes::copy_from_slice(c)).is_err() {
                break;
            }
        }
        assert!(kept <= MAX_RAW + (1 << 16));
    }

    #[test]
    fn random_chunks_never_panic() {
        let mut state: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let zipped = gzip(&body());
        for _ in 0..2000 {
            let mut raw = zipped.clone();
            for _ in 0..(next() % 4) {
                let i = (next() as usize) % raw.len();
                raw[i] = (next() % 256) as u8;
            }
            raw.truncate(1 + (next() as usize) % raw.len());
            let _ = read(true, &raw, 1 + (next() as usize) % 300);
            let _ = read(false, &raw, 1 + (next() as usize) % 300);
        }
    }
}
