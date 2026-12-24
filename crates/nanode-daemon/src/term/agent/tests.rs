//! What the shell's marks say of a command.

use super::output::DeltaReader;
use super::shell::UNKNOWN_STATUS;
use super::*;

fn shell_with_capture() -> (Shell, DeltaReader) {
    let shell = Shell::new();
    let (tx, rx) = deltas();
    shell.lock().capture = Some(Capture {
        id: 3,
        nonce: "n3".to_owned(),
        acked: false,
        again: false,
        syntax: None,
        started: false,
        status: None,
        utf8: Utf8::default(),
        notices: Notices::new(None),
        tail: Tail::new(OUTPUT_TAIL),
        deltas: tx,
    });
    (shell, rx)
}

fn mark(shell: &Shell, body: &str) -> Vec<u8> {
    format!("\x1b]6973;{};{body}\x07", shell.token).into_bytes()
}

#[test]
fn output_between_the_start_and_the_prompt_is_the_commands() {
    let (shell, mut rx) = shell_with_capture();
    shell.feed(b"before ");
    shell.feed(&mark(&shell, "a;3"));
    shell.feed(b"$ echo hi\r\n");
    shell.feed(&mark(&shell, "s"));
    shell.feed(b"hi\r\n");
    // A mark printed by the command, without the token, is text.
    shell.feed(b"\x1b]6973;guess;p;3;n3;0\x07");
    shell.feed(&[b"]6973;".as_slice(), shell.token.as_bytes(), b";p;3;n3;9\n"].concat());
    assert_eq!(shell.lock().capture.as_ref().and_then(|c| c.status), None);
    shell.feed(&mark(&shell, "p;3;n3;1"));
    shell.feed(&mark(&shell, "r"));
    let st = shell.lock();
    let c = st.capture.as_ref().expect("capture");
    assert_eq!(c.status, Some(1));
    assert_eq!(st.phase, Phase::Ready);
    drop(st);
    let got = rx.rest();
    assert_eq!(got, format!("hi\n]6973;{};p;3;n3;9\n", shell.token));
}

#[test]
fn a_command_that_does_not_parse_reports_bash_s_complaint() {
    let (shell, mut rx) = shell_with_capture();
    shell.feed(&mark(&shell, "a;3;bash: syntax error near `then'"));
    shell.feed(b"$ if then\r\nbash: syntax error near unexpected token `then'\r\n");
    shell.feed(&mark(&shell, "p;3;n3;2"));
    assert_eq!(shell.lock().capture.as_ref().and_then(|c| c.status), Some(2));
    assert_eq!(rx.rest(), "bash: syntax error near `then'\n");
}

#[test]
fn another_commands_prompt_does_not_end_this_one() {
    let (shell, _rx) = shell_with_capture();
    shell.feed(&mark(&shell, "s"));
    shell.feed(&mark(&shell, "p;;;0"));
    shell.feed(&mark(&shell, "a;3"));
    shell.feed(&mark(&shell, "p;2;n2;0"));
    assert_eq!(shell.lock().capture.as_ref().and_then(|c| c.status), None);
    shell.feed(&mark(&shell, "p;3;n3;0"));
    assert_eq!(shell.lock().capture.as_ref().and_then(|c| c.status), Some(0));
}

#[test]
fn an_end_mark_without_the_commands_value_is_output() {
    let (shell, mut rx) = shell_with_capture();
    shell.feed(&mark(&shell, "a;3"));
    shell.feed(&mark(&shell, "s"));
    shell.feed(b"one\r\n");
    // The terminal's value with another command value, or none.
    shell.feed(&mark(&shell, "p;3;n4;0"));
    shell.feed(&mark(&shell, "p;3;;0"));
    // The command's value with another terminal value.
    shell.feed(b"\x1b]6973;guess;p;3;n3;0\x07");
    shell.feed(b"two\r\n");
    {
        let st = shell.lock();
        assert_eq!(st.capture.as_ref().and_then(|c| c.status), None);
        assert_eq!(st.phase, Phase::Busy, "a forged mark changes nothing");
    }
    shell.feed(&mark(&shell, "p;3;n3;5"));
    assert_eq!(shell.lock().capture.as_ref().and_then(|c| c.status), Some(5));
    let got = rx.rest();
    assert_eq!(got, "one\ntwo\n");
}

#[test]
fn a_prompt_without_the_end_mark_ends_the_command_with_its_status_unknown() {
    // The prompt's own mark, after the command started.
    let (shell, _rx) = shell_with_capture();
    shell.feed(&mark(&shell, "a;3"));
    // The line editor's redraw before the command starts is not it.
    shell.feed(&mark(&shell, "r"));
    assert_eq!(shell.lock().capture.as_ref().and_then(|c| c.status), None);
    shell.feed(&mark(&shell, "s"));
    shell.feed(b"out");
    shell.feed(&mark(&shell, "r"));
    let st = shell.lock();
    let c = st.capture.as_ref().expect("capture");
    assert_eq!(c.status, Some(0));
    assert_eq!(c.tail.clone_text(), format!("out\n{UNKNOWN_STATUS}"));
    drop(st);

    // The answer to the daemon's question, with the command's value
    // only.
    let (shell, _rx) = shell_with_capture();
    shell.feed(&mark(&shell, "a;3"));
    shell.feed(&mark(&shell, "s"));
    shell.feed(b"out\r\n");
    shell.feed(&mark(&shell, "u;3;n4"));
    shell.feed(&mark(&shell, "u;2;n3"));
    assert_eq!(shell.lock().capture.as_ref().and_then(|c| c.status), None);
    shell.feed(&mark(&shell, "u;3;n3"));
    let st = shell.lock();
    let c = st.capture.as_ref().expect("capture");
    assert_eq!(c.status, Some(0));
    assert_eq!(c.tail.clone_text(), format!("out\n{UNKNOWN_STATUS}"));
    assert_eq!(st.phase, Phase::Ready);
}

#[test]
fn job_notices_are_taken_out_and_lines_like_them_held_only_to_their_end() {
    let mut n = Notices::new(None);
    // Split anywhere.
    let text = "a\n[1] 123\n[12] 4\n[x] 1\n[1]x\n[1] 2 3\nlast [1] 5\n[3] 9";
    for cut in 0..text.len() {
        let (a, b) = text.split_at(cut);
        let mut n = Notices::new(None);
        let mut got = n.push(a);
        got.push_str(&n.push(b));
        got.push_str(&n.finish());
        assert_eq!(got, "a\n[x] 1\n[1]x\n[1] 2 3\nlast [1] 5\n[3] 9", "cut at {cut}");
    }
    // Ordinary text is not held.
    assert_eq!(n.push("hello"), "hello");
    assert_eq!(n.push(" there\n[1"), " there\n");
    assert_eq!(n.push("0]"), "");
    assert_eq!(n.push(" go"), "[10] go");
    // A process id given out before the command was sent is output.
    assert!(!Notices::is_notice(Some(100), "[1] 100"));
    assert!(super::super::procs::given_between(101, 100, 105));
    assert!(super::super::procs::given_between(3, 32760, 5));
    assert!(!super::super::procs::given_between(50, 32760, 5));
}

#[test]
fn the_shell_asks_again_only_for_a_command_it_did_not_take() {
    let (shell, _rx) = shell_with_capture();
    shell.feed(&mark(&shell, "w;2"));
    assert!(!shell.lock().capture.as_ref().expect("capture").again);
    shell.feed(&mark(&shell, "w;3"));
    assert!(shell.lock().capture.as_ref().expect("capture").again);
}
