//! Characters taken out of text that came from outside (a CI log, a name
//! GitHub sends) before a model or a person reads it: control characters,
//! and those that show nothing but change how the text around them reads
//! (review finding S6).

/// Whether `c` is a Unicode format character (general category Cf, as of
/// Unicode 16.0): the soft hyphen, zero-width spaces and joiners, direction
/// marks and overrides, the byte order mark, tag characters and the like.
pub fn is_format(c: char) -> bool {
    matches!(
        u32::from(c),
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

/// Whether `c` is removed from outside text: a control character (category
/// Cc, the line feed and the tab included: callers keep those themselves
/// where a line break is wanted), a format character, or the line or
/// paragraph separator.
pub fn is_hidden(c: char) -> bool {
    c.is_control() || is_format(c) || matches!(c, '\u{2028}' | '\u{2029}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_characters() {
        for c in [
            '\u{0}',
            '\n',
            '\t',
            '\r',
            '\u{1b}',
            '\u{7f}',
            '\u{85}',
            '\u{ad}',
            '\u{200b}',
            '\u{200d}',
            '\u{200e}',
            '\u{202e}',
            '\u{2060}',
            '\u{2066}',
            '\u{2069}',
            '\u{feff}',
            '\u{2028}',
            '\u{2029}',
            '\u{e0001}',
            '\u{e007f}',
        ] {
            assert!(is_hidden(c), "{:x}", u32::from(c));
        }
        for c in [
            'a', ' ', '-', '\u{a0}', '\u{3000}', '\u{2010}', '\u{2212}', 'é', '中',
        ] {
            assert!(!is_hidden(c), "{:x}", u32::from(c));
        }
    }
}
