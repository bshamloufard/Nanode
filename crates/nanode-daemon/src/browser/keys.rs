//! Key names for `browser_press` (`Enter`, `Tab`, `Control+a`) as the
//! fields of CDP's `Input.dispatchKeyEvent`. The names are the DOM's `key`
//! values; modifiers are joined with `+`. Shift with a letter, digit or
//! punctuation types what it types on a US keyboard (`Shift+1` is `!`).

/// One key press, ready for `Input.dispatchKeyEvent`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Press {
    /// The DOM `key`.
    pub key: String,
    /// The DOM `code`.
    pub code: String,
    /// Windows virtual key code, which Chromium uses to recognise the key.
    pub key_code: u32,
    /// What the key types, if anything; empty with Control, Alt or Meta held.
    pub text: String,
    /// CDP's bit field: Alt 1, Control 2, Meta 4, Shift 8.
    pub modifiers: u32,
}

/// Named keys: (name, code, key code, text).
const NAMED: &[(&str, &str, u32, &str)] = &[
    ("Enter", "Enter", 13, "\r"),
    ("Tab", "Tab", 9, ""),
    ("Escape", "Escape", 27, ""),
    ("Backspace", "Backspace", 8, ""),
    ("Delete", "Delete", 46, ""),
    ("Insert", "Insert", 45, ""),
    ("ArrowLeft", "ArrowLeft", 37, ""),
    ("ArrowUp", "ArrowUp", 38, ""),
    ("ArrowRight", "ArrowRight", 39, ""),
    ("ArrowDown", "ArrowDown", 40, ""),
    ("Home", "Home", 36, ""),
    ("End", "End", 35, ""),
    ("PageUp", "PageUp", 33, ""),
    ("PageDown", "PageDown", 34, ""),
    (" ", "Space", 32, " "),
    ("F1", "F1", 112, ""),
    ("F2", "F2", 113, ""),
    ("F3", "F3", 114, ""),
    ("F4", "F4", 115, ""),
    ("F5", "F5", 116, ""),
    ("F6", "F6", 117, ""),
    ("F7", "F7", 118, ""),
    ("F8", "F8", 119, ""),
    ("F9", "F9", 120, ""),
    ("F10", "F10", 121, ""),
    ("F11", "F11", 122, ""),
    ("F12", "F12", 123, ""),
];

/// Digits and punctuation on a US keyboard: (character, with Shift, code,
/// key code). Shift with the first types the second.
const US_KEYS: &[(char, char, &str, u32)] = &[
    ('1', '!', "Digit1", 49),
    ('2', '@', "Digit2", 50),
    ('3', '#', "Digit3", 51),
    ('4', '$', "Digit4", 52),
    ('5', '%', "Digit5", 53),
    ('6', '^', "Digit6", 54),
    ('7', '&', "Digit7", 55),
    ('8', '*', "Digit8", 56),
    ('9', '(', "Digit9", 57),
    ('0', ')', "Digit0", 48),
    ('-', '_', "Minus", 189),
    ('=', '+', "Equal", 187),
    ('[', '{', "BracketLeft", 219),
    (']', '}', "BracketRight", 221),
    ('\\', '|', "Backslash", 220),
    (';', ':', "Semicolon", 186),
    ('\'', '"', "Quote", 222),
    (',', '<', "Comma", 188),
    ('.', '>', "Period", 190),
    ('/', '?', "Slash", 191),
    ('`', '~', "Backquote", 192),
];

/// Other spellings agents use.
const ALIASES: &[(&str, &str)] = &[
    ("return", "Enter"),
    ("esc", "Escape"),
    ("del", "Delete"),
    ("space", " "),
    ("left", "ArrowLeft"),
    ("up", "ArrowUp"),
    ("right", "ArrowRight"),
    ("down", "ArrowDown"),
    ("pgup", "PageUp"),
    ("pgdn", "PageDown"),
];

/// Reads `Control+Shift+Tab`, `Enter`, `a`.
pub fn parse(spec: &str) -> Result<Press, String> {
    let parts: Vec<&str> = if spec == "+" || spec.ends_with("++") {
        // The key itself is `+`.
        let mut p: Vec<&str> = spec
            .trim_end_matches('+')
            .split('+')
            .filter(|s| !s.is_empty())
            .collect();
        p.push("+");
        p
    } else {
        spec.split('+').map(str::trim).collect()
    };
    let Some((key, held)) = parts.split_last() else {
        return Err("no key named".to_owned());
    };
    let mut modifiers = 0;
    for m in held {
        modifiers |= match m.to_ascii_lowercase().as_str() {
            "alt" | "option" => 1,
            "control" | "ctrl" => 2,
            "meta" | "cmd" | "command" | "super" => 4,
            "shift" => 8,
            other => return Err(format!("{other:?} is not a modifier (Alt, Control, Meta, Shift)")),
        };
    }
    let lower = key.to_ascii_lowercase();
    let name = ALIASES
        .iter()
        .find(|(alias, _)| *alias == lower)
        .map_or(*key, |(_, name)| *name);
    let shortcut = modifiers & (1 | 2 | 4) != 0;
    if let Some((key, code, key_code, text)) = NAMED.iter().find(|(n, ..)| n.eq_ignore_ascii_case(name)) {
        return Ok(Press {
            key: (*key).to_owned(),
            code: (*code).to_owned(),
            key_code: *key_code,
            text: if shortcut {
                String::new()
            } else {
                (*text).to_owned()
            },
            modifiers,
        });
    }
    let mut chars = name.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return Err(format!(
            "{key:?} is not a key: use a single character or a name such as Enter, Tab, Escape, Backspace, ArrowDown"
        ));
    };
    let shifted = modifiers & 8 != 0;
    let row = US_KEYS
        .iter()
        .find(|(plain, shift, ..)| c == *plain || c == *shift);
    let (typed, code, key_code) = match (c, row) {
        ('a'..='z' | 'A'..='Z', _) => (
            if shifted { c.to_ascii_uppercase() } else { c },
            format!("Key{}", c.to_ascii_uppercase()),
            u32::from(c.to_ascii_uppercase()),
        ),
        (_, Some((plain, shift, code, key_code))) => (
            if shifted && c == *plain { *shift } else { c },
            (*code).to_owned(),
            *key_code,
        ),
        _ => (c, String::new(), 0),
    };
    Ok(Press {
        key: typed.to_string(),
        code,
        key_code,
        text: if shortcut {
            String::new()
        } else {
            typed.to_string()
        },
        modifiers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_keys_and_chords() {
        let enter = parse("Enter").unwrap();
        assert_eq!(
            (enter.key.as_str(), enter.key_code, enter.text.as_str()),
            ("Enter", 13, "\r")
        );
        let all = parse("Control+a").unwrap();
        assert_eq!(
            (all.key.as_str(), all.code.as_str(), all.key_code),
            ("a", "KeyA", 65)
        );
        assert_eq!((all.modifiers, all.text.as_str()), (2, ""));
        let back = parse("shift+tab").unwrap();
        assert_eq!((back.key.as_str(), back.modifiers), ("Tab", 8));
        assert_eq!(parse("Ctrl++").unwrap().key, "+");
        assert_eq!(parse("esc").unwrap().key, "Escape");
    }

    #[test]
    fn shift_types_the_shifted_character_of_a_us_keyboard() {
        let fields = |p: Press| (p.key, p.code, p.key_code, p.text);
        let s = |v: &str| v.to_owned();
        assert_eq!(
            fields(parse("Shift+1").unwrap()),
            (s("!"), s("Digit1"), 49, s("!"))
        );
        assert_eq!(
            fields(parse("Shift+/").unwrap()),
            (s("?"), s("Slash"), 191, s("?"))
        );
        assert_eq!(
            fields(parse("Shift+'").unwrap()),
            (s("\""), s("Quote"), 222, s("\""))
        );
        assert_eq!(parse("Shift+=").unwrap().text, "+");
        assert_eq!(parse("Shift+a").unwrap().text, "A");
        // Unshifted punctuation, and a shifted character named itself.
        assert_eq!(fields(parse("-").unwrap()), (s("-"), s("Minus"), 189, s("-")));
        assert_eq!(fields(parse("@").unwrap()), (s("@"), s("Digit2"), 50, s("@")));
        // A shortcut types nothing.
        assert_eq!(parse("Control+Shift+1").unwrap().text, "");
    }

    #[test]
    fn unknown_names_are_refused() {
        assert!(parse("Hyper+a").is_err());
        assert!(parse("Banana").is_err());
    }
}
