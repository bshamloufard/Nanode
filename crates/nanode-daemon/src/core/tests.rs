//! The core as a whole, with nothing installed.

use super::start::{Servers, start};
use super::*;
use crate::users::Resolution;
use nanode_proto::daemon::{ControlCall, ControlRequest};
use serde_json::json;

/// The connection sends what is queued once it sees the stop, and then
/// closes: the answer to `shutdown` must be queued by then. Checked as
/// the connection does it, from another thread, many times over.
#[test]
fn the_answer_to_shutdown_is_queued_before_the_stop() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let dir = tempfile::tempdir().expect("tmp");
    let settings = Settings::nothing_installed(dir.path());
    let (stop, mut stopped) = watch::channel(false);
    let (target, _target) = watch::channel(Target::default());
    let forwarder = "127.0.0.1:9".parse().expect("address");
    let mcp = rt
        .block_on(crate::mcp::Server::start(dir.path().join("no-socket"), &[]))
        .expect("mcp");
    let (core, _task, _terms) = {
        let _rt = rt.enter();
        start(
            settings,
            Resolution::Same,
            crate::firewall::Report::default(),
            Uuid::new_v4(),
            stop,
            target,
            Servers { forwarder, mcp },
        )
    };
    let welcome: Welcome = serde_json::from_value(json!({
        "protocol": 1,
        "thread_id": Uuid::new_v4(),
        "session_token": "fake-session-token",
        "proxy_token": "fake-proxy-token",
        "git_token": "fake-git-token",
        "acked_event_n": 0,
        "resolved_approvals": [],
        "config": {
            "model": "fake-model",
            "git_user": {"name": "Fake", "email": "fake@example.invalid"},
            "git_proxy_url": "http://127.0.0.1:9/git"
        }
    }))
    .expect("welcome");
    let (link, mut out) = crate::uplink::uplink();
    core.send(Msg::Connected {
        welcome: Box::new(welcome),
        link,
        control_url: Url::parse("ws://127.0.0.1:9/").expect("url"),
        opened_with: "fake-daemon-token".to_owned(),
    })
    .expect("core");
    for id in 1..=300 {
        stopped.borrow_and_update();
        core.send(Msg::Control(Box::new(ControlToDaemon::Req(ControlRequest {
            id,
            call: ControlCall::Shutdown(nanode_proto::daemon::Shutdown {
                reason: "test".to_owned(),
            }),
        }))))
        .expect("core");
        while !stopped.has_changed().expect("stop") {
            std::hint::spin_loop();
        }
        let mut answered = false;
        while let Some(msg) = out.try_recv() {
            answered |= matches!(msg, DaemonToControl::Res(res) if res.id == id);
        }
        assert!(answered, "shutdown {id}: the stop came before its answer");
    }
    rt.shutdown_background();
}

/// Firewall rules that go away while the daemon runs, and cannot be
/// put back, end the terminals and refuse new ones, with the notice
/// the daemon gives at start when it cannot add them.
#[test]
fn a_firewall_that_goes_away_stops_the_agent() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let dir = tempfile::tempdir().expect("tmp");
    // A stand-in `nft`: the table is gone and cannot be added again.
    // Copied into place by another process, so that no child forked
    // meanwhile holds it open for writing.
    let source = dir.path().join("nft.sh");
    std::fs::write(
        &source,
        "#!/bin/sh\n\
         if [ \"$1\" = -f ]; then cat >/dev/null; echo 'Error: Operation not permitted' >&2; exit 1; fi\n\
         echo 'Error: No such file or directory' >&2; exit 1\n",
    )
    .expect("write");
    let nft = dir.path().join("nft");
    assert!(
        std::process::Command::new("install")
            .arg("-m")
            .arg("755")
            .arg(&source)
            .arg(&nft)
            .status()
            .expect("install")
            .success()
    );
    std::fs::create_dir_all(dir.path().join("home")).expect("home");
    std::fs::create_dir_all(dir.path().join("workspace")).expect("workspace");
    let settings = Settings {
        firewall: Some("metadata".to_owned()),
        ..Settings::nothing_installed(dir.path())
    };
    let firewall = crate::firewall::Report {
        watch: Some(crate::firewall::Watch {
            nft,
            plan: crate::firewall::Plan {
                metadata: true,
                closed: None,
            },
            // Long enough for a busy machine to open the terminal first.
            every: Duration::from_secs(2),
        }),
        ..Default::default()
    };
    let (stop, _stopped) = watch::channel(false);
    let (target, _target) = watch::channel(Target::default());
    let forwarder = "127.0.0.1:9".parse().expect("address");
    let mcp = rt
        .block_on(crate::mcp::Server::start(dir.path().join("no-socket"), &[]))
        .expect("mcp");
    let (core, _task, terms) = {
        let _rt = rt.enter();
        start(
            settings,
            Resolution::Same,
            firewall,
            Uuid::new_v4(),
            stop,
            target,
            Servers { forwarder, mcp },
        )
    };
    let welcome: Welcome = serde_json::from_value(json!({
        "protocol": 1,
        "thread_id": Uuid::new_v4(),
        "session_token": "fake-session-token",
        "proxy_token": "fake-proxy-token",
        "git_token": "fake-git-token",
        "acked_event_n": 0,
        "resolved_approvals": [],
        "config": {
            "model": "fake-model",
            "git_user": {"name": "Fake", "email": "fake@example.invalid"},
            "git_proxy_url": "http://127.0.0.1:9/git"
        }
    }))
    .expect("welcome");
    let (link, mut out) = crate::uplink::uplink();
    core.send(Msg::Connected {
        welcome: Box::new(welcome),
        link,
        control_url: Url::parse("ws://127.0.0.1:9/").expect("url"),
        opened_with: "fake-daemon-token".to_owned(),
    })
    .expect("core");

    let open = |id| ControlRequest {
        id,
        call: ControlCall::TermOpen(nanode_proto::daemon::TermOpen {
            terminal_id: None,
            cols: 80,
            rows: 24,
        }),
    };
    let answer = |res: crate::term::LinkOut| match res {
        crate::term::LinkOut::Text(msg) => match *msg {
            DaemonToControl::Res(res) => res,
            other => panic!("not an answer: {other:?}"),
        },
        crate::term::LinkOut::Frame(..) => panic!("a frame, not an answer"),
    };
    rt.block_on(async {
        let mut terminal = terms.connect();
        // A terminal opened while the rules are there.
        terminal.request(open(1));
        loop {
            let got = tokio::time::timeout(Duration::from_secs(10), terminal.recv())
                .await
                .expect("an answer in time")
                .expect("an answer");
            if let crate::term::LinkOut::Text(_) = &got {
                let res = answer(got);
                assert!(res.error.is_none(), "{res:?}");
                break;
            }
        }
        assert_eq!(terms.list().len(), 1);

        // The rules go: the owner is told as at start.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let notice = loop {
            let msg = tokio::time::timeout_at(deadline, out.recv())
                .await
                .expect("the notice in time")
                .expect("the link");
            if let DaemonToControl::Event(event) = msg {
                let text = serde_json::to_string(&event).expect("json");
                if text.contains("is not in place") {
                    break text;
                }
            }
        };
        assert!(
            notice.contains(codes::HARNESS_UNAVAILABLE)
                && notice.contains("The firewall that keeps the agent from")
                && notice.contains("could not be added again")
                && notice.contains("Operation not permitted"),
            "{notice}"
        );
        // The terminal is ended, and no new one is made.
        while !terms.list().is_empty() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the terminal is still there"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        terminal.request(open(2));
        loop {
            let got = tokio::time::timeout(Duration::from_secs(10), terminal.recv())
                .await
                .expect("an answer in time")
                .expect("an answer");
            if let crate::term::LinkOut::Text(_) = &got {
                let res = answer(got);
                let error = res.error.expect("refused");
                assert!(error.message.contains("cannot run safely"), "{error:?}");
                break;
            }
        }
        assert!(terms.list().is_empty());
    });
    rt.shutdown_background();
}
