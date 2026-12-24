//! The built `nanode` at a prompt that hides what is typed, on a terminal
//! of its own: whatever ends the prompt, the terminal shows typing again.

use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// Where nothing listens. No request is made before the prompt is answered.
const NOWHERE: &str = "http://127.0.0.1:9";

/// How long anything here may take.
const LIMIT: Duration = Duration::from_secs(20);

/// Reads the terminal until `end` was printed; returns everything read.
async fn read_until(pty: &mut pty_process::Pty, end: &str) -> String {
    let mut shown = String::new();
    let mut buf = [0; 1024];
    let read = async {
        while !shown.contains(end) {
            // Linux answers EIO once every program on the terminal ended.
            let Ok(n @ 1..) = pty.read(&mut buf).await else {
                break;
            };
            shown.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
    };
    let timed_out = tokio::time::timeout(LIMIT, read).await.is_err();
    assert!(
        !timed_out && shown.contains(end),
        "{end:?} was never shown: {shown:?}"
    );
    shown
}

/// Runs `nanode secrets set` on a new terminal, sends `keys` at its prompt,
/// and returns the terminal's settings afterwards, as `stty -a` prints them.
async fn settings_after(keys: &[u8]) -> String {
    let state = tempfile::tempdir().unwrap();
    let (mut pty, pts) = pty_process::open().unwrap();
    // The shell outlives the client, as a person's shell does, and then
    // says what the client left behind. Its trap keeps Ctrl-C from ending
    // the shell too.
    let script = r#"trap : INT; "$NANODE" secrets set DEMO; echo "status $?"; stty -a; echo done."#;
    let mut shell = pty_process::Command::new("sh")
        .args(["-c", script])
        .env("NANODE", env!("CARGO_BIN_EXE_nanode"))
        .env("NANODE_URL", NOWHERE)
        .env("NANODE_CONFIG_DIR", state.path())
        .spawn(pts)
        .unwrap();
    read_until(&mut pty, "Value of DEMO: ").await;
    wait_for_echo_off(&pty).await;
    pty.write_all(keys).await.unwrap();
    let shown = read_until(&mut pty, "done.").await;
    shell.wait().await.unwrap();
    shown
}

/// The prompt may be printed before the echo is off; keys sent in between
/// would test nothing.
async fn wait_for_echo_off(pty: &pty_process::Pty) {
    use std::os::fd::AsFd as _;
    let deadline = std::time::Instant::now() + LIMIT;
    loop {
        let terminal = pty.as_fd().try_clone_to_owned().unwrap();
        let out = std::process::Command::new("stty")
            .arg("-a")
            .stdin(terminal)
            .output()
            .unwrap();
        if !echoes(&String::from_utf8_lossy(&out.stdout)) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the prompt never hid what is typed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn echoes(settings: &str) -> bool {
    settings.split_whitespace().any(|setting| setting == "echo")
}

#[tokio::test]
async fn a_prompt_ended_by_ctrl_c_leaves_a_terminal_that_shows_typing() {
    let shown = settings_after(b"dummy\x03").await;
    assert!(shown.contains("status 130"), "Ctrl-C ends the client: {shown}");
    assert!(echoes(&shown), "typing is shown again: {shown}");
}

#[tokio::test]
async fn an_answered_prompt_leaves_a_terminal_that_shows_typing() {
    let shown = settings_after(b"dummy value\n").await;
    assert!(!shown.contains("dummy value"), "the answer is hidden: {shown}");
    assert!(echoes(&shown), "typing is shown again: {shown}");
}
