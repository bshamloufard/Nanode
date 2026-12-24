//! Whether a file is an MP4 with its index, found out without decoding it.

use std::path::Path;

/// The most top-level boxes an MP4 is read for.
const MAX_BOXES: usize = 10_000;

/// Checks, without decoding, that `path` holds an MP4 with its index: a
/// run of top-level boxes whose sizes add up to the file's length, an
/// `ftyp` box first and a `moov` box among them. Returns its length.
pub fn check_mp4(path: &Path) -> Result<u64, String> {
    use std::io::{Read, Seek, SeekFrom};
    let unreadable = |e: std::io::Error| format!("the recording cannot be read: {e}");
    let not_mp4 = |why: String| format!("the recording is not an MP4 with its index: {why}");
    let mut file = std::fs::File::open(path).map_err(unreadable)?;
    let len = file.metadata().map_err(unreadable)?.len();
    if len == 0 {
        return Err("the recording is empty".to_owned());
    }
    let (mut at, mut boxes, mut moov) = (0u64, 0usize, false);
    while at < len {
        boxes += 1;
        if boxes > MAX_BOXES {
            return Err(not_mp4(format!("more than {MAX_BOXES} boxes")));
        }
        if len - at < 8 {
            return Err(not_mp4(format!("a box header cut short at byte {at}")));
        }
        let mut head = [0u8; 16];
        file.seek(SeekFrom::Start(at))
            .and_then(|_| file.read_exact(&mut head[..8]))
            .map_err(unreadable)?;
        let kind = [head[4], head[5], head[6], head[7]];
        if !kind.iter().all(|b| b.is_ascii_alphanumeric() || *b == b' ') {
            return Err(not_mp4(format!("no box type at byte {at}")));
        }
        let size = match u32::from_be_bytes([head[0], head[1], head[2], head[3]]) {
            // The last box, to the end of the file.
            0 => len - at,
            1 => {
                if len - at < 16 {
                    return Err(not_mp4(format!("a box header cut short at byte {at}")));
                }
                file.read_exact(&mut head[8..16]).map_err(unreadable)?;
                let mut large = [0u8; 8];
                large.copy_from_slice(&head[8..16]);
                match u64::from_be_bytes(large) {
                    size if size < 16 => {
                        return Err(not_mp4(format!("a box of {size} bytes at byte {at}")));
                    }
                    size => size,
                }
            }
            n if n < 8 => return Err(not_mp4(format!("a box of {n} bytes at byte {at}"))),
            n => u64::from(n),
        };
        if size > len - at {
            return Err(not_mp4(format!(
                "the box at byte {at} runs {} bytes past the end",
                size - (len - at)
            )));
        }
        if at == 0 && &kind != b"ftyp" {
            return Err(not_mp4("it does not start with an ftyp box".to_owned()));
        }
        if &kind == b"moov" {
            if size <= 8 {
                return Err(not_mp4("its moov box is empty".to_owned()));
            }
            moov = true;
        }
        at += size;
    }
    if !moov {
        return Err(not_mp4("it has no moov box".to_owned()));
    }
    Ok(len)
}

#[cfg(test)]
mod tests {
    use super::check_mp4;

    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = u32::try_from(body.len() + 8)
            .expect("small")
            .to_be_bytes()
            .to_vec();
        b.extend(kind);
        b.extend(body);
        b
    }

    fn mp4(boxes: &[Vec<u8>]) -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::new().expect("tmp");
        std::fs::write(file.path(), boxes.concat()).expect("write");
        file
    }

    #[test]
    fn an_mp4_needs_ftyp_first_a_moov_and_sizes_that_add_up() {
        let ftyp = mp4_box(b"ftyp", b"isomiso2");
        let moov = mp4_box(b"moov", &[0; 40]);
        let mdat = mp4_box(b"mdat", &[7; 100]);
        let good = mp4(&[ftyp.clone(), moov.clone(), mdat.clone()]);
        assert_eq!(check_mp4(good.path()), Ok(16 + 48 + 108));
        // A last box that runs to the end (size 0), and a 64-bit size.
        let mut open_ended = mdat.clone();
        open_ended[..4].copy_from_slice(&0u32.to_be_bytes());
        assert!(check_mp4(mp4(&[ftyp.clone(), moov.clone(), open_ended]).path()).is_ok());
        let mut large = 1u32.to_be_bytes().to_vec();
        large.extend(b"free");
        large.extend(24u64.to_be_bytes());
        large.extend([0; 8]);
        assert!(check_mp4(mp4(&[ftyp.clone(), large, moov.clone()]).path()).is_ok());

        for (bad, why) in [
            (mp4(&[]), "empty"),
            (mp4(&[moov.clone(), ftyp.clone()]), "ftyp"),
            (mp4(&[ftyp.clone(), mdat.clone()]), "no moov"),
            (mp4(&[ftyp.clone(), mp4_box(b"moov", b"")]), "moov box is empty"),
            // Cut short, as a recording killed before it wrote its index.
            (
                mp4(&[ftyp.clone(), moov.clone(), mdat[..50].to_vec()]),
                "past the end",
            ),
            (mp4(&[ftyp.clone(), moov.clone(), vec![0, 0, 0]]), "cut short"),
            (
                mp4(&[
                    ftyp.clone(),
                    moov.clone(),
                    vec![0, 0, 0, 4, b'f', b'r', b'e', b'e'],
                ]),
                "4 bytes",
            ),
            (mp4(&[ftyp.clone(), moov.clone(), vec![0; 64]]), "no box type"),
            (
                mp4(&[b"<html><body>not a video</body></html>".to_vec()]),
                "no box type",
            ),
        ] {
            let e = check_mp4(bad.path()).expect_err(why);
            assert!(e.contains(why), "{why}: {e}");
        }
    }
}
