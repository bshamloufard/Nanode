//! Replaces known values with `[redacted:<name>]` in everything that leaves
//! the sandbox as text (daemon-protocol.md, Secrets): the daemon's own
//! tokens and the user's secrets. Best effort: a value that was encoded or
//! printed in part passes through. A stream sent in pieces (an item's
//! deltas) holds back an end that could be the start of a value until the
//! next piece shows whether it is ([`Redactor::hold_from`]), so a value
//! split across deltas is scrubbed whole.
//!
//! A [`Redactor`] is a handle: its clones share one list, so a value added
//! once is scrubbed at once by every holder (the core, a capsule write in
//! progress, the daemon's log). Each change builds a new matcher; a scan
//! only takes a reference to the current one.
//!
//! The matcher finds the first [`KEY_LEN`] bytes of every value in one pass
//! (Aho-Corasick over keys of one length, so at most one key ends at each
//! position), then checks the whole value where a key matched. Where
//! several values match at the same place, the longest wins.

use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, LazyLock, RwLock};
use std::time::{Duration, Instant};

use aho_corasick::AhoCorasick;
use serde_json::Value;

/// Values shorter than this, in characters, are not replaced: they would
/// match ordinary text.
pub const MIN_CHARS: usize = 8;

/// The length of the key every value is found by. A value of [`MIN_CHARS`]
/// characters has at least this many bytes.
const KEY_LEN: usize = 8;

/// How many of the daemon's own token values are always kept of each name,
/// however old: the newest. Of the tokens that live long (the session's,
/// the running harness's) only the newest one or two are ever valid. (A
/// user's secrets are all kept: old values stay for the life of the
/// daemon.)
const KEPT_PER_NAME: usize = 4;

/// How long every token is kept, however many newer ones came. The short
/// tokens (boot, proxy, git) overlap: each stays valid for its 15 minutes
/// after the next was given out. A margin on top covers the two clocks.
const TOKEN_LIFE: Duration = Duration::from_secs(20 * 60);

/// A shared, growing list of values to scrub.
#[derive(Clone, Default)]
pub struct Redactor {
    table: Arc<RwLock<Arc<Table>>>,
}

/// One value and the name it is replaced by.
#[derive(Clone)]
struct Entry {
    value: String,
    name: Arc<str>,
    /// When one of the daemon's own tokens was last given; `None` for a
    /// secret of the user's.
    given: Option<Instant>,
}

#[derive(Clone, Default)]
struct Table {
    entries: Vec<Entry>,
    matcher: Option<Matcher>,
}

#[derive(Clone)]
struct Matcher {
    keys: AhoCorasick,
    /// For each key, the entries that start with it, longest first.
    groups: Vec<Vec<usize>>,
}

/// The redactor the daemon's log writer uses; the core adds to this one.
static PROCESS: LazyLock<Redactor> = LazyLock::new(Redactor::default);

impl Redactor {
    /// The process's redactor: the one the log is scrubbed with.
    pub fn process() -> Self {
        PROCESS.clone()
    }

    /// Remembers one of the daemon's own tokens under `name`.
    pub fn add(&self, name: &str, value: &str) {
        self.add_at(name, value, Instant::now());
    }

    /// [`Redactor::add`] at `now`, forgetting the tokens that can no
    /// longer be valid.
    fn add_at(&self, name: &str, value: &str, now: Instant) {
        self.change(|entries| {
            // A token given again is as new as any: it moves to the end.
            entries.retain(|e| e.given.is_none() || e.value != value);
            push(entries, name, value, Some(now));
            forget_old_tokens(entries, now);
        });
    }

    /// Remembers the user's secrets, `(name, value)`. Each value is also
    /// kept as it appears inside a JSON string (the session log is JSON
    /// lines), when that differs. Nothing is ever forgotten.
    pub fn add_secrets<'a>(&self, secrets: impl IntoIterator<Item = (&'a str, &'a str)>) {
        let secrets: Vec<(&str, &str)> = secrets.into_iter().collect();
        self.change(|entries| {
            for (name, value) in secrets {
                push(entries, name, value, None);
                if let Some(escaped) = json_escaped(value) {
                    push(entries, name, &escaped, None);
                }
            }
        });
    }

    /// `text` with every known value replaced.
    pub fn text(&self, text: &str) -> String {
        match self.current().replace(text) {
            Some(replaced) => replaced,
            None => text.to_owned(),
        }
    }

    /// Where to cut `text`, the stream so far of something sent in pieces,
    /// so that what is before the cut can be redacted and sent: before the
    /// longest end of it that is the start of a known value (shorter than
    /// the value), and before a value that would be cut. `text.len()` when
    /// nothing need wait.
    pub fn hold_from(&self, text: &str) -> usize {
        let table = self.current();
        let bytes = text.as_bytes();
        let mut held = 0;
        for entry in &table.entries {
            let value = entry.value.as_bytes();
            let longest = (value.len() - 1).min(bytes.len());
            if let Some(k) = (held + 1..=longest).rev().find(|&k| bytes.ends_with(&value[..k])) {
                held = k;
            }
        }
        let mut cut = text.len() - held;
        for (start, entry) in table.matches(text) {
            if start < cut && cut < start + table.entries[entry].value.len() {
                cut = start;
            }
        }
        cut
    }

    /// The length in bytes of the longest known value (0 for none): a piece
    /// of a longer text read with this many bytes more on each side holds
    /// every value that touches it whole.
    pub fn longest(&self) -> usize {
        self.current()
            .entries
            .iter()
            .map(|e| e.value.len())
            .max()
            .unwrap_or(0)
    }

    /// Bytes `range` of `window`, a piece of a longer text, as lossy UTF-8
    /// with every known value that touches the range replaced whole (a
    /// value only partly in the range is replaced too, never shown in
    /// part). `window` should reach [`Redactor::longest`] bytes past the
    /// range on each side where the text has them.
    pub fn bytes_in(&self, window: &[u8], range: std::ops::Range<usize>) -> String {
        let table = self.current();
        let end = range.end.min(window.len());
        let start = range.start.min(end);
        let mut out = String::new();
        let mut at = start;
        for (m, entry) in table.matches_bytes(window) {
            let m_end = m + table.entries[entry].value.len();
            if m_end <= start || m >= end {
                continue;
            }
            if m > at {
                out.push_str(&String::from_utf8_lossy(&window[at..m]));
            }
            out.push_str("[redacted:");
            out.push_str(&table.entries[entry].name);
            out.push(']');
            at = at.max(m_end.min(end));
        }
        if at < end {
            out.push_str(&String::from_utf8_lossy(&window[at..end]));
        }
        out
    }

    /// The name of a known value `text` holds, if any.
    pub fn find(&self, text: &str) -> Option<String> {
        let table = self.current();
        table.first(text).map(|i| table.entries[i].name.to_string())
    }

    /// `value` with every string in it redacted, keys included.
    pub fn json(&self, value: &Value) -> Value {
        let table = self.current();
        json_with(&table, value)
    }

    fn current(&self) -> Arc<Table> {
        let guard = self
            .table
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(&guard)
    }

    /// Applies `edit` to a copy of the list and puts the copy, with its
    /// matcher, in place.
    fn change(&self, edit: impl FnOnce(&mut Vec<Entry>)) {
        let mut guard = self
            .table
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut entries = guard.entries.clone();
        edit(&mut entries);
        let matcher = Matcher::build(&entries);
        *guard = Arc::new(Table { entries, matcher });
    }
}

/// Adds a value unless it is too short or already known.
fn push(entries: &mut Vec<Entry>, name: &str, value: &str, given: Option<Instant>) {
    if value.chars().count() < MIN_CHARS || value.len() < KEY_LEN || entries.iter().any(|e| e.value == value)
    {
        return;
    }
    entries.push(Entry {
        value: value.to_owned(),
        name: Arc::from(name),
        given,
    });
}

/// Drops the tokens older than [`TOKEN_LIFE`] that have at least
/// [`KEPT_PER_NAME`] newer ones of their name.
fn forget_old_tokens(entries: &mut Vec<Entry>, now: Instant) {
    let mut newer: HashMap<Arc<str>, usize> = HashMap::new();
    let mut keep = vec![true; entries.len()];
    // Tokens lie in the order they were given, so the newest come first
    // from the end.
    for (i, entry) in entries.iter().enumerate().rev() {
        let Some(given) = entry.given else { continue };
        let newer = newer.entry(Arc::clone(&entry.name)).or_default();
        keep[i] = *newer < KEPT_PER_NAME || now.duration_since(given) <= TOKEN_LIFE;
        *newer += 1;
    }
    let mut keep = keep.into_iter();
    entries.retain(|_| keep.next().unwrap_or(true));
}

/// `value` as it is written inside a JSON string, when that differs.
fn json_escaped(value: &str) -> Option<String> {
    let quoted = serde_json::to_string(value).ok()?;
    let inner = &quoted[1..quoted.len() - 1];
    (inner != value).then(|| inner.to_owned())
}

fn json_with(table: &Table, value: &Value) -> Value {
    let text = |s: &str| table.replace(s).unwrap_or_else(|| s.to_owned());
    match value {
        Value::String(s) => Value::String(text(s)),
        Value::Array(items) => Value::Array(items.iter().map(|v| json_with(table, v)).collect()),
        Value::Object(map) => {
            Value::Object(map.iter().map(|(k, v)| (text(k), json_with(table, v))).collect())
        }
        other => other.clone(),
    }
}

impl Matcher {
    fn build(entries: &[Entry]) -> Option<Self> {
        let mut keys: Vec<&[u8]> = Vec::new();
        let mut index: HashMap<&[u8], usize> = HashMap::new();
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for (i, entry) in entries.iter().enumerate() {
            let key = &entry.value.as_bytes()[..KEY_LEN];
            let k = *index.entry(key).or_insert_with(|| {
                keys.push(key);
                groups.push(Vec::new());
                keys.len() - 1
            });
            groups[k].push(i);
        }
        if keys.is_empty() {
            return None;
        }
        for group in &mut groups {
            group.sort_by_key(|&i| std::cmp::Reverse(entries[i].value.len()));
        }
        match AhoCorasick::new(&keys) {
            Ok(keys) => Some(Self { keys, groups }),
            Err(e) => {
                // Only a size limit can refuse keys this small; nothing is
                // scrubbed rather than the daemon stopping. Said once per
                // change, without the values.
                tracing::error!(error = %e, "cannot build the redaction matcher");
                None
            }
        }
    }
}

impl Table {
    /// Every match, left to right, longest first at each place, not
    /// overlapping: `(start, entry)`.
    fn matches(&self, text: &str) -> Vec<(usize, usize)> {
        self.matches_bytes(text.as_bytes())
    }

    /// [`Table::matches`] in bytes that need not be UTF-8 (a value is, so a
    /// match is too).
    fn matches_bytes(&self, bytes: &[u8]) -> Vec<(usize, usize)> {
        let mut found = Vec::new();
        let Some(m) = &self.matcher else {
            return found;
        };
        // Keys all have one length, so hits come in the order they start.
        let mut from = 0;
        for hit in m.keys.find_overlapping_iter(bytes) {
            let start = hit.start();
            if start < from {
                continue;
            }
            let rest = &bytes[start..];
            let whole = m.groups[hit.pattern().as_usize()]
                .iter()
                .copied()
                .find(|&i| rest.starts_with(self.entries[i].value.as_bytes()));
            if let Some(entry) = whole {
                from = start + self.entries[entry].value.len();
                found.push((start, entry));
            }
        }
        found
    }

    fn first(&self, text: &str) -> Option<usize> {
        self.matches(text).first().map(|&(_, entry)| entry)
    }

    /// `text` with its matches replaced; `None` when there is none.
    fn replace(&self, text: &str) -> Option<String> {
        let found = self.matches(text);
        if found.is_empty() {
            return None;
        }
        let mut out = String::with_capacity(text.len());
        let mut copied = 0;
        for (start, entry) in found {
            let entry = &self.entries[entry];
            // A value is valid UTF-8, so a match starts and ends on a
            // character boundary.
            out.push_str(&text[copied..start]);
            out.push_str("[redacted:");
            out.push_str(&entry.name);
            out.push(']');
            copied = start + entry.value.len();
        }
        out.push_str(&text[copied..]);
        Some(out)
    }
}

/// The daemon's log writer: each log record is scrubbed with
/// [`Redactor::process`] before it reaches standard error.
#[derive(Clone, Copy, Default)]
pub struct LogWriter;

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogWriter {
    type Writer = LogRecord;

    fn make_writer(&'a self) -> Self::Writer {
        LogRecord(Vec::new())
    }
}

/// One log record, written out scrubbed when dropped.
pub struct LogRecord(Vec<u8>);

impl Write for LogRecord {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for LogRecord {
    fn drop(&mut self) {
        if self.0.is_empty() {
            return;
        }
        let text = String::from_utf8_lossy(&self.0);
        let scrubbed = PROCESS.text(&text);
        let _ = std::io::stderr().lock().write_all(scrubbed.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_of_bytes_is_scrubbed_of_values_it_only_partly_holds() {
        let r = Redactor::default();
        assert_eq!(r.longest(), 0);
        assert_eq!(r.bytes_in(b"plain \xff", 0..7), "plain \u{FFFD}");
        r.add_secrets([("A", "dummy-secret"), ("B", "dummy")]);
        assert_eq!(r.longest(), "dummy-secret".len());
        let window = b"ab dummy-secret cd";
        // Whole, cut at its start, cut at its end, a byte of it.
        assert_eq!(r.bytes_in(window, 0..window.len()), "ab [redacted:A] cd");
        assert_eq!(r.bytes_in(window, 0..5), "ab [redacted:A]");
        assert_eq!(r.bytes_in(window, 10..18), "[redacted:A] cd");
        assert_eq!(r.bytes_in(window, 9..10), "[redacted:A]");
        assert_eq!(r.bytes_in(window, 0..3), "ab ");
        assert_eq!(r.bytes_in(window, 15..40), " cd");
        assert_eq!(r.bytes_in(window, 40..50), "");
    }

    #[test]
    fn a_stream_is_held_from_an_end_that_could_start_a_value() {
        let r = Redactor::default();
        assert_eq!(r.hold_from("nothing known"), 13);
        r.add_secrets([("A", "sk-ant-fake-é-1"), ("B", "fake-é-1-and-more")]);
        // No end of it starts a value.
        assert_eq!(r.hold_from("all good"), 8);
        assert_eq!(r.hold_from(""), 0);
        // The longest end that does, shorter than the value.
        assert_eq!(r.hold_from("x s"), 2);
        assert_eq!(r.hold_from("x sk-ant-fake-\u{e9}"), 2);
        // A whole value is not held, but one that the start of another cuts
        // is held from its own start.
        assert_eq!(r.hold_from("x sk-ant-fake-é-1 ok"), "x sk-ant-fake-é-1 ok".len());
        assert_eq!(r.hold_from("x sk-ant-fake-é-1"), 2);
        assert_eq!(r.hold_from("sk-ant-fake-é-1-and"), 0);
    }

    #[test]
    fn exact_values_are_replaced_by_name() {
        let r = Redactor::default();
        r.add("proxy_token", "nanode-dummy-proxy-1");
        r.add("git_token", "nanode-dummy-git-1");
        r.add("short", "abc");
        assert_eq!(
            r.text("a nanode-dummy-proxy-1 b nanode-dummy-git-1 abc"),
            "a [redacted:proxy_token] b [redacted:git_token] abc"
        );
        let v = serde_json::json!({"x": ["nanode-dummy-git-1"], "nanode-dummy-git-1": 1});
        assert_eq!(
            r.json(&v),
            serde_json::json!({"x": ["[redacted:git_token]"], "[redacted:git_token]": 1})
        );
    }

    #[test]
    fn clones_share_the_list() {
        let r = Redactor::default();
        let held = r.clone();
        r.add_secrets([("API_KEY", "nanode-dummy-api-key")]);
        assert_eq!(held.text("k=nanode-dummy-api-key"), "k=[redacted:API_KEY]");
    }

    #[test]
    fn the_longest_value_at_a_place_wins_and_matches_do_not_overlap() {
        let r = Redactor::default();
        r.add_secrets([
            ("SHORT", "abcdefgh"),
            ("LONG", "abcdefghijkl"),
            ("OTHER", "ijklmnopq"),
        ]);
        assert_eq!(r.text("abcdefghijkl"), "[redacted:LONG]");
        // The long one is not there whole: the short one is, and then the
        // other one starts inside nothing already replaced.
        assert_eq!(r.text("abcdefghijk"), "[redacted:SHORT]ijk");
        assert_eq!(r.text("xxabcdefghijklmnopq"), "xx[redacted:LONG]mnopq");
        assert_eq!(
            r.text("abcdefgh abcdefghijkl"),
            "[redacted:SHORT] [redacted:LONG]"
        );
        // A key that matches where the value does not, then the value.
        assert_eq!(r.text("abcdefgXabcdefgh"), "abcdefgX[redacted:SHORT]");
        assert_eq!(r.text("aabcdefgh"), "a[redacted:SHORT]");
    }

    #[test]
    fn short_values_are_kept_and_characters_are_counted() {
        let r = Redactor::default();
        r.add_secrets([("SEVEN", "1234567"), ("WIDE", "ééééééé")]);
        // Seven characters (fourteen bytes) is too short.
        assert_eq!(r.text("1234567 ééééééé"), "1234567 ééééééé");
        r.add_secrets([("EIGHT", "éééééééé")]);
        assert_eq!(r.text("xéééééééé"), "x[redacted:EIGHT]");
    }

    #[test]
    fn the_json_form_of_a_value_is_scrubbed_too() {
        let r = Redactor::default();
        r.add_secrets([("PEM", "line one\nline \"two\"")]);
        assert_eq!(r.text("x line one\nline \"two\" y"), "x [redacted:PEM] y");
        let log = serde_json::to_string(&serde_json::json!({"out": "line one\nline \"two\""})).unwrap();
        assert_eq!(r.text(&log), r#"{"out":"[redacted:PEM]"}"#);
    }

    #[test]
    fn a_token_goes_once_it_is_old_and_replaced_and_secrets_stay() {
        let r = Redactor::default();
        r.add_secrets([("KEEP", "nanode-dummy-keep")]);
        let start = Instant::now();
        r.add_at("token", "nanode-dummy-first", start);
        for i in 0..KEPT_PER_NAME {
            r.add_at("token", &format!("nanode-dummy-token-{i:04}"), start + TOKEN_LIFE);
        }
        // Replaced many times over, and still within its life.
        assert_eq!(r.text("nanode-dummy-first"), "[redacted:token]");
        let later = start + TOKEN_LIFE + Duration::from_secs(1);
        r.add_at("other", "nanode-dummy-other", later);
        assert_eq!(r.text("nanode-dummy-first"), "nanode-dummy-first");
        // Older than any life, and still the newest of their name.
        r.add_at("other", "nanode-dummy-other-2", later + TOKEN_LIFE * 100);
        assert_eq!(r.text("nanode-dummy-token-0000"), "[redacted:token]");
        assert_eq!(r.text("nanode-dummy-keep"), "[redacted:KEEP]");
        assert_eq!(r.find("a nanode-dummy-keep b").as_deref(), Some("KEEP"));
        assert_eq!(r.find("nothing here"), None);
    }

    #[test]
    fn a_token_given_again_is_new_again() {
        let r = Redactor::default();
        let start = Instant::now();
        r.add_at("token", "nanode-dummy-again", start);
        let later = start + TOKEN_LIFE * 2;
        r.add_at("token", "nanode-dummy-again", later);
        for i in 0..KEPT_PER_NAME {
            r.add_at("token", &format!("nanode-dummy-token-{i:04}"), later);
        }
        assert_eq!(r.text("nanode-dummy-again"), "[redacted:token]");
    }

    /// A daemon connected for hours gets a proxy and a git token every ten
    /// minutes; its session token and the running harness's token are still
    /// the ones it began with.
    #[test]
    fn a_token_still_in_use_outlives_many_newer_ones_of_other_names() {
        let r = Redactor::default();
        r.add("session_token", "nanode-dummy-session");
        r.add("mcp_token", "nanode-dummy-mcp");
        for i in 0..100 {
            r.add("proxy_token", &format!("nanode-dummy-proxy-{i:04}"));
            r.add("git_token", &format!("nanode-dummy-git-{i:04}"));
        }
        assert_eq!(
            r.text("nanode-dummy-session nanode-dummy-mcp nanode-dummy-git-0099"),
            "[redacted:session_token] [redacted:mcp_token] [redacted:git_token]"
        );
    }

    /// The bound of daemon-protocol.md's best effort, measured: 200 values
    /// of 64 bytes, over 64 KiB of text. The bound is generous for a busy
    /// machine running other tests; a release build is about ten times
    /// faster than this debug one.
    #[test]
    fn two_hundred_values_scrub_64_kib_quickly() {
        let r = Redactor::default();
        let values: Vec<(String, String)> = (0..200)
            .map(|i| {
                (
                    format!("SECRET_{i}"),
                    format!("nanode-dummy-{i:03}-{}", "v".repeat(47)),
                )
            })
            .collect();
        r.add_secrets(values.iter().map(|(n, v)| (n.as_str(), v.as_str())));
        // Ordinary text with a few values in it and many near-misses (the
        // first bytes of a value, not followed by the rest).
        let mut text = String::new();
        let mut i = 0;
        while text.len() < 64 * 1024 {
            text.push_str("let x = compute(y) + 42; // nanode-dummy-");
            if i % 50 == 0 {
                text.push_str(&values[i % 200].1);
            }
            text.push('\n');
            i += 1;
        }
        let rounds = 50;
        let started = std::time::Instant::now();
        let mut out = String::new();
        for _ in 0..rounds {
            out = r.text(&text);
        }
        let each = started.elapsed() / rounds;
        assert!(out.contains("[redacted:SECRET_0]"), "nothing was replaced");
        assert!(!out.contains(&values[0].1));
        eprintln!("scrubbing 64 KiB with 200 values of 64 bytes: {each:?}");
        assert!(each < std::time::Duration::from_millis(20), "{each:?} per 64 KiB");
    }
}
