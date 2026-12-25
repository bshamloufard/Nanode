//! The terminal relay (client-protocol.md, `term.*` and Binary frames;
//! daemon-protocol.md, Terminals), against a scripted daemon. Orders that
//! race in production (a socket closing while `term.open` is answered, a
//! daemon reconnecting before it answers, a detach once the daemon is
//! gone) are forced here one step at a time.

mod common;

use std::time::Duration;

use common::*;
use nanode_control::terminals::INPUT_QUEUE_FRAMES;
use nanode_proto::client::{
    ClientOp, ErrorMsg, MAX_TERMINAL_INPUT_BYTES, ServerMsg, TermAttached, TermClosed, TermDetach, TermOpen,
    TermResize,
};
use nanode_proto::common::ErrorInfo;
use nanode_proto::daemon::{ControlCall, ControlToDaemon, DaemonToControl, Response, Welcome};
use serde_json::json;
use uuid::Uuid;

const QUIET: Duration = Duration::from_millis(300);

fn output(number: u32, data: &[u8]) -> Vec<u8> {
    let mut out = vec![2];
    out.extend_from_slice(&number.to_be_bytes());
    out.extend_from_slice(data);
    out
}

fn input(channel: u16, data: &[u8]) -> Vec<u8> {
    let mut out = vec![1];
    out.extend_from_slice(&channel.to_be_bytes());
    out.extend_from_slice(data);
    out
}

fn client_output(channel: u16, data: &[u8]) -> Vec<u8> {
    let mut out = vec![2];
    out.extend_from_slice(&channel.to_be_bytes());
    out.extend_from_slice(data);
    out
}

fn daemon_input(number: u32, data: &[u8]) -> Vec<u8> {
    let mut out = vec![1];
    out.extend_from_slice(&number.to_be_bytes());
    out.extend_from_slice(data);
    out
}

async fn term_open(c: &mut ClientConn, thread: Uuid, terminal_id: Option<&str>, req_id: &str) {
    term_open_sized(c, thread, terminal_id, req_id, 80, 24).await;
}

async fn term_open_sized(
    c: &mut ClientConn,
    thread: Uuid,
    terminal_id: Option<&str>,
    req_id: &str,
    cols: u16,
    rows: u16,
) {
    c.send(&ClientOp::TermOpen(TermOpen {
        thread_id: thread,
        terminal_id: terminal_id.map(str::to_owned),
        cols,
        rows,
        req_id: req_id.to_owned(),
        no_wake: false,
    }))
    .await;
}

/// `term.open` that leaves a sleeping thread asleep.
async fn term_open_no_wake(c: &mut ClientConn, thread: Uuid, req_id: &str) {
    c.send(&ClientOp::TermOpen(TermOpen {
        thread_id: thread,
        terminal_id: Some("agent".to_owned()),
        cols: 80,
        rows: 24,
        req_id: req_id.to_owned(),
        no_wake: true,
    }))
    .await;
}

/// The next control message a daemon gets; binary frames are not
/// expected.
async fn daemon_msg(d: &mut DaemonConn) -> ControlToDaemon {
    match d.frame().await {
        Frame::Text(t) => serde_json::from_str(&t).unwrap(),
        other => panic!("expected a control message, got {other:?}"),
    }
}

/// Wait for a control request matching `pick`, skipping other messages.
async fn daemon_req<T>(d: &mut DaemonConn, mut pick: impl FnMut(u64, &ControlCall) -> Option<T>) -> T {
    loop {
        if let ControlToDaemon::Req(r) = daemon_msg(d).await
            && let Some(t) = pick(r.id, &r.call)
        {
            return t;
        }
    }
}

/// The daemon's `term.open` request: its id and terminal id.
async fn open_req(d: &mut DaemonConn) -> (u64, Option<String>) {
    daemon_req(d, |id, call| match call {
        ControlCall::TermOpen(o) => Some((id, o.terminal_id.clone())),
        _ => None,
    })
    .await
}

async fn detach_req(d: &mut DaemonConn) -> u32 {
    daemon_req(d, |_, call| match call {
        ControlCall::TermDetach(t) => Some(t.number),
        _ => None,
    })
    .await
}

async fn answer_open(d: &mut DaemonConn, id: u64, terminal_id: &str, number: u32) {
    d.send(&DaemonToControl::Res(Response {
        id,
        ok: true,
        result: Some(
            json!({ "terminal_id": terminal_id, "number": number, "cols": 80, "rows": 24, "created": true }),
        ),
        error: None,
    }))
    .await;
}

/// The next binary frame a daemon gets, skipping control messages.
async fn daemon_binary(d: &mut DaemonConn) -> Vec<u8> {
    loop {
        match d.frame().await {
            Frame::Binary(b) => return b,
            Frame::Text(_) => {}
            Frame::Closed(c) => panic!("daemon closed with {c}"),
        }
    }
}

/// The next message a client gets that is not a thread patch; a binary
/// frame before it fails the test.
async fn client_msg(c: &mut ClientConn) -> ServerMsg {
    loop {
        match c.frame().await {
            Frame::Text(t) => match serde_json::from_str(&t).unwrap() {
                ServerMsg::ThreadPatch(_) => {}
                m => return m,
            },
            other => panic!("expected a message, got {other:?}"),
        }
    }
}

async fn attached(c: &mut ClientConn) -> TermAttached {
    match client_msg(c).await {
        ServerMsg::TermAttached(a) => a,
        other => panic!("expected term.attached, got {other:?}"),
    }
}

async fn closed(c: &mut ClientConn) -> TermClosed {
    match client_msg(c).await {
        ServerMsg::TermClosed(t) => t,
        other => panic!("expected term.closed, got {other:?}"),
    }
}

async fn error(c: &mut ClientConn) -> ErrorMsg {
    match client_msg(c).await {
        ServerMsg::Error(e) => e,
        other => panic!("expected error, got {other:?}"),
    }
}

/// The next binary frame a client gets, skipping messages.
async fn client_binary(c: &mut ClientConn) -> Vec<u8> {
    loop {
        match c.frame().await {
            Frame::Binary(b) => return b,
            Frame::Text(_) => {}
            Frame::Closed(code) => panic!("client closed with {code}"),
        }
    }
}

/// Nothing but thread patches for a while.
async fn client_quiet(c: &mut ClientConn) {
    loop {
        match c.frame_within(QUIET).await {
            None => return,
            Some(Frame::Text(t)) if t.contains("\"thread.patch\"") => {}
            Some(other) => panic!("expected nothing, got {other:?}"),
        }
    }
}

/// No request of the daemon for a while (binary frames fail the test too).
async fn daemon_quiet(d: &mut DaemonConn) {
    loop {
        match d.frame_within(QUIET).await {
            None => return,
            Some(Frame::Text(t)) => {
                let m: ControlToDaemon = serde_json::from_str(&t).unwrap();
                assert!(!matches!(m, ControlToDaemon::Req(_)), "unexpected request {m:?}");
            }
            Some(other) => panic!("expected nothing, got {other:?}"),
        }
    }
}

/// Open a terminal from `c` and answer it as the daemon with `number`.
async fn attach(
    c: &mut ClientConn,
    d: &mut DaemonConn,
    thread: Uuid,
    terminal_id: Option<&str>,
    number: u32,
) -> u16 {
    let req = format!("r-{number}");
    term_open(c, thread, terminal_id, &req).await;
    let (id, _) = open_req(d).await;
    answer_open(d, id, terminal_id.unwrap_or("u1"), number).await;
    let a = attached(c).await;
    assert_eq!(a.req_id, req);
    assert_eq!(a.thread_id, thread);
    a.channel
}

/// Reconnect a daemon with the session token of `welcome`; the new
/// welcome holds the token for the next reconnect.
async fn reconnect(app: &TestApp, welcome: &Welcome, boot_id: Uuid) -> (DaemonConn, Welcome) {
    let mut d = DaemonConn::connect(app, Some(welcome.session_token.expose()))
        .await
        .expect("daemon accepted");
    let welcome = d.hello(hello(boot_id, 0, 1, None)).await;
    d.send(&DaemonToControl::Status(status(None, 0))).await;
    (d, welcome)
}

/// The relay's dropped-frame count, once it reaches `at_least`.
async fn dropped_reaches(app: &TestApp, at_least: u64) {
    for _ in 0..100 {
        if app.core.terminals.dropped_frames() >= at_least {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("dropped frames stayed at {}", app.core.terminals.dropped_frames());
}

#[tokio::test]
async fn bytes_round_trip_between_clients_and_numbers() {
    let log = capture_log();
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    // Bytes made at run time, to look for afterwards.
    let typed = format!("typed-{}", Uuid::new_v4().simple());
    let printed = format!("printed-{}", Uuid::new_v4().simple());
    let scroll = format!("scroll-{}", Uuid::new_v4().simple());

    let mut c1 = ClientConn::open(&app, &token).await;
    term_open(&mut c1, thread, None, "r-1").await;
    let (id, terminal_id) = open_req(&mut d).await;
    assert_eq!(terminal_id, None);
    // The scrollback may come before the answer; the client still gets
    // `term.attached` first.
    d.send_binary(output(7, scroll.as_bytes())).await;
    answer_open(&mut d, id, "u1", 7).await;
    let a = attached(&mut c1).await;
    assert_eq!(
        (a.channel, a.terminal_id.as_str(), a.req_id.as_str()),
        (1, "u1", "r-1")
    );
    assert_eq!(client_binary(&mut c1).await, client_output(1, scroll.as_bytes()));

    c1.send_binary(input(1, typed.as_bytes())).await;
    assert_eq!(daemon_binary(&mut d).await, daemon_input(7, typed.as_bytes()));
    d.send_binary(output(7, printed.as_bytes())).await;
    assert_eq!(client_binary(&mut c1).await, client_output(1, printed.as_bytes()));
    // An empty frame is relayed too.
    c1.send_binary(input(1, b"")).await;
    assert_eq!(daemon_binary(&mut d).await, daemon_input(7, b""));

    // A second client on the same terminal: its own number and channel.
    let mut c2 = ClientConn::open(&app, &token).await;
    let ch2 = attach(&mut c2, &mut d, thread, Some("u1"), 8).await;
    assert_eq!(ch2, 1);
    d.send_binary(output(8, b"to-c2")).await;
    assert_eq!(client_binary(&mut c2).await, client_output(1, b"to-c2"));
    c2.send_binary(input(1, b"from-c2")).await;
    assert_eq!(daemon_binary(&mut d).await, daemon_input(8, b"from-c2"));
    client_quiet(&mut c1).await;

    // Output larger than a client frame is split, in order.
    let big: Vec<u8> = (0..150 * 1024).map(|i| (i % 251) as u8).collect();
    d.send_binary(output(8, &big)).await;
    let mut got = Vec::new();
    while got.len() < big.len() {
        let f = client_binary(&mut c2).await;
        assert_eq!(&f[..3], &[2, 0, 1]);
        assert!(f.len() <= 3 + 64 * 1024);
        got.extend_from_slice(&f[3..]);
    }
    assert_eq!(got, big);

    // Resize is forwarded with the number; out of range is refused.
    c2.send(&ClientOp::TermResize(TermResize {
        channel: 1,
        cols: 100,
        rows: 30,
    }))
    .await;
    let resized = daemon_req(&mut d, |_, call| match call {
        ControlCall::TermResize(r) => Some((r.number, r.cols, r.rows)),
        _ => None,
    })
    .await;
    assert_eq!(resized, (8, 100, 30));
    c2.send(&ClientOp::TermResize(TermResize {
        channel: 1,
        cols: 501,
        rows: 30,
    }))
    .await;
    assert_eq!(error(&mut c2).await.code.as_str(), "invalid_request");

    // Detach: the client hears term.closed without a code, the daemon is
    // told; a new attach gets a new channel.
    c1.send(&ClientOp::TermDetach(TermDetach { channel: 1 })).await;
    assert_eq!(
        closed(&mut c1).await,
        TermClosed {
            channel: 1,
            exit_code: None
        }
    );
    assert_eq!(detach_req(&mut d).await, 7);
    let ch = attach(&mut c1, &mut d, thread, Some("u1"), 9).await;
    assert_eq!(ch, 2, "channels are not reused");

    // Frames for a channel the socket does not hold, or of the wrong kind,
    // are dropped; output for a detached number goes nowhere.
    let before = app.core.terminals.dropped_frames();
    c1.send_binary(input(1, b"old-channel")).await;
    c1.send_binary(input(5, b"never-held")).await;
    c1.send_binary(client_output(2, b"wrong-kind")).await;
    c1.send_binary(vec![1, 0]).await;
    d.send_binary(output(7, b"detached")).await;
    c1.send_binary(input(2, b"ok")).await;
    assert_eq!(daemon_binary(&mut d).await, daemon_input(9, b"ok"));
    dropped_reaches(&app, before + 5).await;
    client_quiet(&mut c1).await;
    // Another socket cannot use c1's channel.
    c2.send_binary(input(2, b"not-mine")).await;
    dropped_reaches(&app, before + 6).await;

    // A client's close detaches its attaches at the daemon.
    c1.close().await;
    assert_eq!(detach_req(&mut d).await, 9);
    d.send_binary(output(8, b"still")).await;
    assert_eq!(client_binary(&mut c2).await, client_output(1, b"still"));

    // Nothing of a terminal's bytes is stored or logged.
    for needle in [&typed, &printed, &scroll] {
        assert!(
            rows_holding(&app.db.pool, needle).await.is_empty(),
            "{needle} stored"
        );
        assert!(!log.contains(needle), "{needle} logged");
    }
}

#[tokio::test]
async fn only_the_owner_may_open() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let (_, other) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let mut c = ClientConn::open(&app, &other).await;
    term_open(&mut c, thread, None, "r-x").await;
    let e = error(&mut c).await;
    assert_eq!(e.code.as_str(), "thread_not_found");
    assert_eq!(e.reference.as_deref(), Some("r-x"));
    term_open(&mut c, Uuid::new_v4(), None, "r-y").await;
    assert_eq!(error(&mut c).await.code.as_str(), "thread_not_found");
    daemon_quiet(&mut d).await;

    // Sizes and ids are checked before anything else.
    let mut mine = ClientConn::open(&app, &token).await;
    for (cols, rows) in [(1, 24), (501, 24), (80, 0), (80, 201)] {
        term_open_sized(&mut mine, thread, None, "r-size", cols, rows).await;
        assert_eq!(error(&mut mine).await.code.as_str(), "invalid_request");
    }
    term_open(&mut mine, thread, Some(""), "r-id").await;
    assert_eq!(error(&mut mine).await.code.as_str(), "invalid_request");
    daemon_quiet(&mut d).await;
}

#[tokio::test]
async fn open_on_a_cold_thread_wakes_it_and_counts_as_use() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let mut c = ClientConn::open(&app, &token).await;
    term_open(&mut c, thread, Some("agent"), "r-1").await;
    let boot = app.provider.boot(1).await;
    let mut d = DaemonConn::connect(&app, Some(&boot.boot_token)).await.unwrap();
    d.hello(hello(Uuid::new_v4(), 0, 1, None)).await;
    d.send(&DaemonToControl::Status(status(None, 0))).await;
    let (id, terminal_id) = open_req(&mut d).await;
    assert_eq!(terminal_id.as_deref(), Some("agent"));
    answer_open(&mut d, id, "agent", 1).await;
    assert_eq!(attached(&mut c).await.channel, 1);
    let reason: Option<String> = sqlx::query_scalar(
        "SELECT data->>'reason' FROM events WHERE thread_id = $1 AND type = 'thread.state'
         AND data->>'state' = 'waking'",
    )
    .bind(thread)
    .fetch_one(&app.db.pool)
    .await
    .unwrap();
    assert_eq!(reason.as_deref(), Some("terminal"));

    // On an active thread, opening moves last_used_at.
    sqlx::query("UPDATE threads SET last_used_at = now() - interval '1 hour' WHERE id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
    term_open(&mut c, thread, Some("agent"), "r-2").await;
    let (id, _) = open_req(&mut d).await;
    answer_open(&mut d, id, "agent", 2).await;
    assert_eq!(attached(&mut c).await.channel, 2);
    let recent: bool =
        sqlx::query_scalar("SELECT last_used_at > now() - interval '1 minute' FROM threads WHERE id = $1")
            .bind(thread)
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
    assert!(recent);
}

/// An app attaches by itself only without waking: a sleeping thread is
/// refused at once and stays asleep. One that is already waking is waited
/// for.
#[tokio::test]
async fn an_open_without_waking_leaves_a_sleeping_thread_asleep() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let before = app.state(thread).await;
    let mut c = ClientConn::open(&app, &token).await;
    let started = std::time::Instant::now();
    term_open_no_wake(&mut c, thread, "r-1").await;
    let e = error(&mut c).await;
    assert_eq!(e.code.as_str(), "thread_not_active");
    assert_eq!(e.reference.as_deref(), Some("r-1"));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(app.state(thread).await, before, "not woken");
    assert_eq!(app.provider.total_creates(), 0);

    // Woken by something else, it is waited for.
    term_open(&mut c, thread, Some("agent"), "r-2").await;
    let boot = app.provider.boot(1).await;
    term_open_no_wake(&mut c, thread, "r-3").await;
    let mut d = DaemonConn::connect(&app, Some(&boot.boot_token)).await.unwrap();
    d.hello(hello(Uuid::new_v4(), 0, 1, None)).await;
    d.send(&DaemonToControl::Status(status(None, 0))).await;
    for number in 1..=2 {
        let (id, _) = open_req(&mut d).await;
        answer_open(&mut d, id, "agent", number).await;
    }
    let mut channels = vec![attached(&mut c).await.req_id, attached(&mut c).await.req_id];
    channels.sort();
    assert_eq!(channels, ["r-2", "r-3"]);
}

#[tokio::test]
async fn a_thread_that_cannot_run_is_refused_at_once() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    sqlx::query("UPDATE threads SET state = 'failed' WHERE id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
    let mut c = ClientConn::open(&app, &token).await;
    let started = std::time::Instant::now();
    term_open(&mut c, thread, None, "r-1").await;
    let e = error(&mut c).await;
    assert_eq!(e.code.as_str(), "thread_not_active");
    assert_eq!(e.reference.as_deref(), Some("r-1"));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(app.state(thread).await, "failed", "not woken");

    let archived = app.thread(&token).await;
    let (status, body) = app
        .patch(
            &token,
            &format!("/v1/threads/{archived}"),
            json!({ "archived": true }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    term_open(&mut c, archived, None, "r-2").await;
    assert_eq!(error(&mut c).await.code.as_str(), "thread_not_active");
    assert_eq!(app.provider.total_creates(), 0);
}

#[tokio::test]
async fn the_wait_for_the_daemons_answer_counts_against_the_one_limit() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| t.terminal_open_wait = Duration::from_secs(1)).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let mut c = ClientConn::open(&app, &token).await;
    let started = std::time::Instant::now();
    term_open(&mut c, thread, Some("agent"), "r-1").await;
    // The daemon is asked and never answers.
    open_req(&mut d).await;
    let e = error(&mut c).await;
    assert_eq!(e.code.as_str(), "unavailable");
    assert_eq!(e.reference.as_deref(), Some("r-1"));
    let took = started.elapsed();
    assert!(
        took >= Duration::from_millis(900) && took < Duration::from_secs(3),
        "{took:?}"
    );
}

#[tokio::test]
async fn an_open_waits_on_notices_not_by_asking_the_database_again_and_again() {
    let log = capture_log();
    let db = need_db!();
    let app = TestApp::start_with(db, |t| t.terminal_open_wait = Duration::from_millis(1500)).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let mut c = ClientConn::open(&app, &token).await;
    term_open(&mut c, thread, None, "r-1").await;
    // The machine is made but its daemon never connects.
    assert_eq!(error(&mut c).await.code.as_str(), "unavailable");
    let looks = log.lines_with(&["terminal open: looking at the thread", &thread.to_string()]);
    // Once at first and once per change of the thread; not every 100 ms.
    assert!((1..=4).contains(&looks), "{looks} looks");
    // And a daemon that connects is found at once.
    term_open(&mut c, thread, None, "r-2").await;
    let boot = app.provider.boot(1).await;
    let mut d = DaemonConn::connect(&app, Some(&boot.boot_token)).await.unwrap();
    d.hello(hello(Uuid::new_v4(), 0, 1, None)).await;
    d.send(&DaemonToControl::Status(status(None, 0))).await;
    let (id, _) = open_req(&mut d).await;
    answer_open(&mut d, id, "t-1", 1).await;
    assert_eq!(attached(&mut c).await.channel, 1);
}

#[tokio::test]
async fn with_no_daemon_after_the_wait_it_is_unavailable() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| t.terminal_open_wait = Duration::from_secs(1)).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let mut c = ClientConn::open(&app, &token).await;
    let started = std::time::Instant::now();
    term_open(&mut c, thread, None, "r-1").await;
    let e = error(&mut c).await;
    assert_eq!(e.code.as_str(), "unavailable");
    assert_eq!(e.reference.as_deref(), Some("r-1"));
    assert!(started.elapsed() >= Duration::from_millis(900));
    // The thread was woken all the same; its machine is being made.
    assert_eq!(app.state(thread).await, "waking");
    // The place it held is free again: the socket can still attach 8.
    let (mut d, _) = {
        let boot = app.provider.boot(1).await;
        let mut d = DaemonConn::connect(&app, Some(&boot.boot_token)).await.unwrap();
        let w = d.hello(hello(Uuid::new_v4(), 0, 1, None)).await;
        d.send(&DaemonToControl::Status(status(None, 0))).await;
        (d, w)
    };
    app.wait_state(thread, "active").await;
    for i in 0..8 {
        attach(&mut c, &mut d, thread, None, 10 + i).await;
    }
}

#[tokio::test]
async fn a_daemon_that_goes_ends_its_channels_and_the_client_attaches_again() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, welcome) = app.running_daemon(&token, thread).await;
    let mut c = ClientConn::open(&app, &token).await;
    let ch1 = attach(&mut c, &mut d, thread, Some("u1"), 1).await;
    let ch2 = attach(&mut c, &mut d, thread, Some("u2"), 2).await;

    // terminal.closed ends the terminal's channels, with its exit code.
    let seq = d
        .event(ev(
            1,
            "terminal.closed",
            None,
            json!({ "terminal_id": "u2", "exit_code": 3 }),
        ))
        .await;
    assert!(seq.is_some());
    assert_eq!(
        closed(&mut c).await,
        TermClosed {
            channel: ch2,
            exit_code: Some(3)
        }
    );
    d.send_binary(output(1, b"alive")).await;
    assert_eq!(client_binary(&mut c).await, client_output(ch1, b"alive"));

    // The connection ends: term.closed without a code.
    d.close().await;
    assert_eq!(
        closed(&mut c).await,
        TermClosed {
            channel: ch1,
            exit_code: None
        }
    );
    // A detach now goes nowhere and fails nothing; input is dropped.
    c.send(&ClientOp::TermDetach(TermDetach { channel: ch1 })).await;
    c.send_binary(input(ch1, b"lost")).await;
    client_quiet(&mut c).await;

    // A new connection: numbers start again; the client attaches again on
    // a new channel; the old attaches are not detached on it.
    let (mut d2, _) = reconnect(&app, &welcome, Uuid::new_v4()).await;
    let ch3 = attach(&mut c, &mut d2, thread, Some("u1"), 1).await;
    assert_eq!(ch3, 3);
    d2.send_binary(output(1, b"again")).await;
    assert_eq!(client_binary(&mut c).await, client_output(ch3, b"again"));
    c.close().await;
    assert_eq!(detach_req(&mut d2).await, 1);
    daemon_quiet(&mut d2).await;
}

#[tokio::test]
async fn caught_up_lists_the_terminals_of_the_last_status() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let mut s = status(None, 0);
    s.terminals = vec![
        serde_json::from_value(
            json!({ "terminal_id": "agent", "title": "agent", "owner": "agent", "cols": 80, "rows": 24 }),
        )
        .unwrap(),
    ];
    d.send(&DaemonToControl::Status(s)).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut c = ClientConn::open(&app, &token).await;
    c.send(&ClientOp::Subscribe(nanode_proto::client::Subscribe {
        thread_id: thread,
        after_seq: None,
    }))
    .await;
    let caught = c
        .until(|m| match m {
            ServerMsg::CaughtUp(c) => Some(c.clone()),
            _ => None,
        })
        .await;
    assert_eq!(caught.terminals.len(), 1);
    assert_eq!(caught.terminals[0].terminal_id, "agent");
}

#[tokio::test]
async fn an_open_answered_after_the_socket_closed_is_detached() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let mut c = ClientConn::open(&app, &token).await;
    term_open(&mut c, thread, None, "r-1").await;
    let (id, _) = open_req(&mut d).await;
    c.close().await;
    for _ in 0..100 {
        if app.core.hub.user_socket_count(user) == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    answer_open(&mut d, id, "u1", 5).await;
    assert_eq!(detach_req(&mut d).await, 5);
    // Output for it goes nowhere.
    let before = app.core.terminals.dropped_frames();
    d.send_binary(output(5, b"nobody")).await;
    dropped_reaches(&app, before + 1).await;
}

#[tokio::test]
async fn a_socket_that_closes_while_the_thread_wakes_opens_nothing() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    let mut c = ClientConn::open(&app, &token).await;
    term_open(&mut c, thread, None, "r-1").await;
    let boot = app.provider.boot(1).await;
    c.close().await;
    for _ in 0..100 {
        if app.core.hub.user_socket_count(user) == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut d = DaemonConn::connect(&app, Some(&boot.boot_token)).await.unwrap();
    d.hello(hello(Uuid::new_v4(), 0, 1, None)).await;
    d.send(&DaemonToControl::Status(status(None, 0))).await;
    app.wait_state(thread, "active").await;
    daemon_quiet(&mut d).await;
}

#[tokio::test]
async fn a_reconnect_before_the_answer_retries_a_named_terminal_only() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d1, welcome) = app.running_daemon(&token, thread).await;
    let mut c = ClientConn::open(&app, &token).await;

    // A named terminal: asked again of the next connection.
    term_open(&mut c, thread, Some("agent"), "r-1").await;
    let _ = open_req(&mut d1).await;
    d1.close().await;
    let (mut d2, welcome) = reconnect(&app, &welcome, Uuid::new_v4()).await;
    let (id, terminal_id) = open_req(&mut d2).await;
    assert_eq!(terminal_id.as_deref(), Some("agent"));
    answer_open(&mut d2, id, "agent", 1).await;
    let a = attached(&mut c).await;
    assert_eq!((a.req_id.as_str(), a.channel), ("r-1", 1));

    // A new terminal: not asked twice, since the first may have made one.
    term_open(&mut c, thread, None, "r-2").await;
    let _ = open_req(&mut d2).await;
    d2.close().await;
    assert_eq!(
        closed(&mut c).await,
        TermClosed {
            channel: 1,
            exit_code: None
        }
    );
    let e = error(&mut c).await;
    assert_eq!(e.code.as_str(), "unavailable");
    assert_eq!(e.reference.as_deref(), Some("r-2"));
    let (mut d3, _) = reconnect(&app, &welcome, Uuid::new_v4()).await;
    daemon_quiet(&mut d3).await;

    // The daemon's refusal reaches the client with its code.
    term_open(&mut c, thread, Some("u9"), "r-3").await;
    let (id, _) = open_req(&mut d3).await;
    d3.send(&DaemonToControl::Res(Response::failure(
        id,
        ErrorInfo::new("terminal_not_found", "No such terminal."),
    )))
    .await;
    let e = error(&mut c).await;
    assert_eq!(
        (e.code.as_str(), e.reference.as_deref()),
        ("terminal_not_found", Some("r-3"))
    );
}

#[tokio::test]
async fn channel_and_attach_limits() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let mut c1 = ClientConn::open(&app, &token).await;
    for n in 1..=8 {
        attach(&mut c1, &mut d, thread, None, n).await;
    }
    term_open(&mut c1, thread, None, "r-9").await;
    let e = error(&mut c1).await;
    assert_eq!(
        (e.code.as_str(), e.reference.as_deref()),
        ("terminal_limit", Some("r-9"))
    );
    daemon_quiet(&mut d).await;

    let mut c2 = ClientConn::open(&app, &token).await;
    for n in 9..=16 {
        attach(&mut c2, &mut d, thread, None, n).await;
    }
    let mut c3 = ClientConn::open(&app, &token).await;
    term_open(&mut c3, thread, None, "r-17").await;
    assert_eq!(error(&mut c3).await.code.as_str(), "terminal_limit");
    daemon_quiet(&mut d).await;

    // A detach frees a place.
    c1.send(&ClientOp::TermDetach(TermDetach { channel: 3 })).await;
    assert_eq!(closed(&mut c1).await.channel, 3);
    assert_eq!(detach_req(&mut d).await, 3);
    attach(&mut c3, &mut d, thread, None, 17).await;
}

#[tokio::test]
async fn an_input_frame_over_64_kib_closes_the_socket_with_1009() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let mut c = ClientConn::open(&app, &token).await;
    let ch = attach(&mut c, &mut d, thread, None, 1).await;
    let full = vec![b'a'; MAX_TERMINAL_INPUT_BYTES];
    c.send_binary(input(ch, &full)).await;
    assert_eq!(daemon_binary(&mut d).await, daemon_input(1, &full));
    c.send_binary(input(ch, &vec![b'a'; MAX_TERMINAL_INPUT_BYTES + 1]))
        .await;
    assert_eq!(c.closed().await, 1009);
    assert_eq!(detach_req(&mut d).await, 1);
}

#[tokio::test]
async fn a_frame_over_the_sockets_message_cap_closes_with_1009_too() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let mut c = ClientConn::open(&app, &token).await;
    c.send_binary(input(1, &vec![b'a'; 2 * 1024 * 1024])).await;
    assert_eq!(c.closed().await, 1009);
}

#[tokio::test]
async fn a_flood_while_the_daemon_stalls_is_held_back_not_buffered() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let mut c = ClientConn::open(&app, &token).await;
    let ch = attach(&mut c, &mut d, thread, None, 1).await;

    // The daemon reads nothing while the client sends far more than the
    // sockets' buffers hold.
    const FRAMES: u32 = 1000;
    let sender = tokio::spawn(async move {
        for i in 0..FRAMES {
            let mut data = i.to_be_bytes().to_vec();
            data.resize(MAX_TERMINAL_INPUT_BYTES, b'x');
            if !c.try_send_binary(input(ch, &data)).await {
                panic!("socket closed at frame {i}");
            }
        }
        c
    });
    let mut full = false;
    for _ in 0..500 {
        let len = app.core.terminals.input_queue_len(thread).unwrap();
        assert!(len <= INPUT_QUEUE_FRAMES, "queue grew to {len}");
        if len == INPUT_QUEUE_FRAMES {
            full = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(full, "the queue never filled: the daemon side did not stall");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        app.core.terminals.input_queue_len(thread),
        Some(INPUT_QUEUE_FRAMES)
    );
    assert!(!sender.is_finished(), "the client was not held back");

    // The daemon reads again: everything arrives, in order.
    for i in 0..FRAMES {
        let frame = daemon_binary(&mut d).await;
        assert_eq!(frame.len(), 5 + MAX_TERMINAL_INPUT_BYTES);
        assert_eq!(&frame[..5], &[1, 0, 0, 0, 1]);
        assert_eq!(u32::from_be_bytes(frame[5..9].try_into().unwrap()), i);
    }
    let mut c = tokio::time::timeout(WAIT, sender).await.unwrap().unwrap();
    assert_eq!(app.core.terminals.input_queue_len(thread), Some(0));
    c.send_binary(input(ch, b"after")).await;
    assert_eq!(daemon_binary(&mut d).await, daemon_input(1, b"after"));
}
