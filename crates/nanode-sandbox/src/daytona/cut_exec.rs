//! What can still be read from an `exec` answer that was cut at the size
//! limit, and so is no longer valid JSON.

/// The exit code and output of a toolbox `ExecuteResponse` body that was
/// cut at the size limit, so is no longer valid JSON. `result` is decoded
/// from `head` as far as it goes; `exitCode` is looked for in `head`, then
/// in `tail` (Daytona writes it first, but nothing promises that). Only
/// unescaped quotes count, so text inside the output cannot pose as a key.
pub fn parse_cut_exec(head: &[u8], tail: &[u8]) -> (Option<i32>, Vec<u8>) {
    let exit_code = find_key(head, b"exitCode", false)
        .or_else(|| find_key(tail, b"exitCode", true))
        .and_then(|(buf, at)| parse_int(&buf[at..]));
    let output = find_key(head, b"result", false)
        .and_then(|(buf, at)| {
            let rest = skip_ws(&buf[at..]);
            rest.strip_prefix(b"\"").map(decode_json_string_prefix)
        })
        .unwrap_or_default();
    (exit_code, output)
}

/// Where the value of `"key":` starts in `buf` (after the colon), at its
/// first (or, with `last`, its last) unescaped occurrence.
fn find_key<'a>(buf: &'a [u8], key: &[u8], last: bool) -> Option<(&'a [u8], usize)> {
    let mut needle = Vec::with_capacity(key.len() + 2);
    needle.push(b'"');
    needle.extend_from_slice(key);
    needle.push(b'"');
    let mut found = None;
    let mut from = 0;
    while let Some(pos) = buf[from..]
        .windows(needle.len())
        .position(|w| w == needle.as_slice())
    {
        let at = from + pos;
        from = at + 1;
        let backslashes = buf[..at].iter().rev().take_while(|b| **b == b'\\').count();
        if backslashes % 2 == 1 {
            continue;
        }
        let after = skip_ws(&buf[at + needle.len()..]);
        let Some(value) = after.strip_prefix(b":") else {
            continue;
        };
        let start = buf.len() - skip_ws(value).len();
        found = Some((buf, start));
        if !last {
            break;
        }
    }
    found
}

fn skip_ws(buf: &[u8]) -> &[u8] {
    let n = buf.iter().take_while(|b| b.is_ascii_whitespace()).count();
    &buf[n..]
}

fn parse_int(buf: &[u8]) -> Option<i32> {
    let n = buf
        .iter()
        .enumerate()
        .take_while(|(i, b)| b.is_ascii_digit() || (*i == 0 && **b == b'-'))
        .count();
    std::str::from_utf8(&buf[..n]).ok()?.parse().ok()
}

/// Decodes a JSON string body (after its opening quote) up to its closing
/// quote or the end of `buf`, whichever comes first. A cut escape at the
/// end is dropped.
fn decode_json_string_prefix(buf: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(buf.len());
    let mut i = 0;
    while i < buf.len() {
        match buf[i] {
            b'"' => break,
            b'\\' => {
                let Some(&esc) = buf.get(i + 1) else { break };
                i += 2;
                let simple = match esc {
                    b'"' => Some(b'"'),
                    b'\\' => Some(b'\\'),
                    b'/' => Some(b'/'),
                    b'b' => Some(0x08),
                    b'f' => Some(0x0c),
                    b'n' => Some(b'\n'),
                    b'r' => Some(b'\r'),
                    b't' => Some(b'\t'),
                    _ => None,
                };
                if let Some(b) = simple {
                    out.push(b);
                    continue;
                }
                if esc != b'u' {
                    continue;
                }
                let Some(first) = hex4(buf.get(i..i + 4)) else {
                    break;
                };
                i += 4;
                let c = if (0xd800..0xdc00).contains(&first) {
                    // A high surrogate needs its low half.
                    match (buf.get(i..i + 2), hex4(buf.get(i + 2..i + 6))) {
                        (Some(b"\\u"), Some(low)) if (0xdc00..0xe000).contains(&low) => {
                            i += 6;
                            char::from_u32(0x10000 + ((first - 0xd800) << 10) + (low - 0xdc00))
                        }
                        (None, _) | (Some(_), None) if i + 6 > buf.len() => break,
                        _ => None,
                    }
                } else {
                    char::from_u32(first)
                };
                let mut utf8 = [0u8; 4];
                out.extend_from_slice(c.unwrap_or('\u{fffd}').encode_utf8(&mut utf8).as_bytes());
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

fn hex4(bytes: Option<&[u8]>) -> Option<u32> {
    u32::from_str_radix(std::str::from_utf8(bytes?).ok()?, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_exec_answer_still_yields_its_output_and_exit_code() {
        // Exit code first, output cut mid-escape.
        // `%` stands for a backslash before `u`, to keep the escapes visible.
        let head = r#"{"exitCode": 3, "result": "line\n\"quoted\" %u00e9%ud83d%ude00 tab\t end%u00"#
            .replace('%', "\\");
        let (code, out) = parse_cut_exec(head.as_bytes(), b"");
        assert_eq!(code, Some(3));
        assert_eq!(out, "line\n\"quoted\" \u{e9}\u{1f600} tab\t end".as_bytes());
        // Exit code last, found in the tail; a fake key inside the output is
        // escaped and does not count.
        let head = br#"{"result":"say \"exitCode\": 99 and more"#;
        let tail = br#"xxxx", "exitCode":-2}"#;
        let (code, out) = parse_cut_exec(head, tail);
        assert_eq!(code, Some(-2));
        assert_eq!(out, br#"say "exitCode": 99 and more"#);
        // Nothing usable.
        assert_eq!(parse_cut_exec(b"garbage", b""), (None, Vec::new()));
    }
}
