//! POSIX shell quoting for the toolbox's `command` string.
//!
//! Daytona's toolbox takes one command string, not an argv. A mistake here
//! is a command injection, so every argument that is not made only of
//! characters with no meaning to the shell is wrapped in single quotes,
//! inside which the shell interprets nothing; a single quote itself is
//! written as `'\''` (close, escaped quote, reopen).

use crate::ProviderError;

/// Characters that never need quoting.
fn is_plain(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '@' | '%' | '+' | '=' | ':' | ',' | '.' | '/' | '-')
}

/// Quotes one argument so a POSIX shell reads it back as exactly one word.
pub fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && arg.chars().all(is_plain) {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('\'');
    for c in arg.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// Quotes an argv into one command line. Refuses an empty argv and a NUL
/// byte, which no argv can carry.
pub fn quote_argv<S: AsRef<str>>(argv: &[S]) -> Result<String, ProviderError> {
    if argv.is_empty() {
        return Err(ProviderError::fatal("exec needs a program to run"));
    }
    let mut words = Vec::with_capacity(argv.len());
    for arg in argv {
        let arg = arg.as_ref();
        if arg.contains('\0') {
            return Err(ProviderError::fatal("an argument contains a NUL byte"));
        }
        words.push(quote_arg(arg));
    }
    Ok(words.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_words_are_left_alone() {
        assert_eq!(quote_arg("ls"), "ls");
        assert_eq!(quote_arg("/opt/nanode/bin/nanoded"), "/opt/nanode/bin/nanoded");
        assert_eq!(quote_arg("--boot-file=/run/x.json"), "--boot-file=/run/x.json");
    }

    #[test]
    fn special_words_are_single_quoted() {
        assert_eq!(quote_arg(""), "''");
        assert_eq!(quote_arg("a b"), "'a b'");
        assert_eq!(quote_arg("$HOME"), "'$HOME'");
        assert_eq!(quote_arg("it's"), "'it'\\''s'");
        assert_eq!(quote_arg("a\nb"), "'a\nb'");
        assert_eq!(quote_arg("`id`"), "'`id`'");
        assert_eq!(quote_arg("*"), "'*'");
        assert_eq!(quote_arg("~"), "'~'");
    }

    #[test]
    fn nul_and_empty_argv_are_refused() {
        assert!(quote_argv::<&str>(&[]).is_err());
        assert!(quote_argv(&["a\0b"]).is_err());
    }

    /// Runs the quoted line through a real `sh` and checks that every
    /// argument comes back byte for byte.
    #[test]
    fn round_trips_through_a_real_shell() {
        let nasty: Vec<String> = vec![
            "plain".into(),
            "with space".into(),
            String::new(),
            "single ' quote".into(),
            "double \" quote".into(),
            "$HOME $(id) `id` ${PATH}".into(),
            "new\nline".into(),
            "tab\there".into(),
            "back\\slash".into(),
            "glob * ? [a]".into(),
            "semi; rm -rf / && echo pwned | cat > x".into(),
            "'".into(),
            "''".into(),
            "\\'".into(),
            "-n".into(),
            "~root".into(),
            "#comment".into(),
            "!event".into(),
            "unicode é ✓".into(),
        ];
        let mut argv = vec!["printf".to_owned(), "%s\\0".to_owned()];
        argv.extend(nasty.iter().cloned());
        let line = quote_argv(&argv).expect("quotable");
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&line)
            .output()
            .expect("sh runs");
        assert!(
            out.status.success(),
            "sh failed: {:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        let got: Vec<String> = out
            .stdout
            .split(|b| *b == 0)
            .map(|s| String::from_utf8(s.to_vec()).expect("utf8"))
            .collect();
        // printf ends every argument with a NUL, so the split leaves one
        // empty piece at the end.
        assert_eq!(&got[..got.len() - 1], &nasty[..]);
        assert_eq!(got.last().map(String::as_str), Some(""));
    }
}
