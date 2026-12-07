//! The desktop's own rules, with shell scripts standing in for its
//! programs: what they print and when they fail is set by files in their
//! directory, so starts, restarts and failures happen when a test wants.

use std::time::Duration;

use nix::sys::signal::{Signal, kill, killpg};
use nix::unistd::Pid;

use super::*;

/// How long a test waits for something that should happen at once.
const SOON: Duration = Duration::from_secs(5);

/// A desktop whose programs are scripts in a directory of the test's.
struct Fake {
    dir: tempfile::TempDir,
    desktop: Desktop,
    reports: Arc<Mutex<Vec<DesktopState>>>,
}

impl Fake {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tmp");
        let d = dir.path().display().to_string();
        let script = |name: &str, body: &str| {
            let path = dir.path().join(name);
            // Run at once while other tests start processes: see
            // `nanode_fakes::executable`.
            nanode_fakes::executable::write(&path, &format!("#!/bin/sh\nD='{d}'\n{body}")).expect("write");
            path
        };
        // Xvfb: `:N` asks for a display; `-displayfd 1` prints it.
        let xvfb = script(
            "Xvfb",
            r#"n=
for a in "$@"; do case "$a" in :*) n="${a#:}";; esac; done
echo "$$" > "$D/xvfb.pid"
if [ -n "$n" ] && [ -e "$D/display-taken" ]; then exit 1; fi
[ -z "$n" ] && n=$(cat "$D/next-display")
[ -e "$D/xvfb-fails" ] && exit 1
[ -e "$D/xvfb-hangs" ] && exec sleep 600
echo "$n"
exec sleep 600
"#,
        );
        // x11vnc: a server, or `-remote` (answered after `remote-delay`).
        let x11vnc = script(
            "x11vnc",
            r#"case " $* " in
*" -remote "*)
  sleep "$(cat "$D/remote-delay" 2>/dev/null || echo 0)"
  case " $* " in *" noviewonly "*) echo "ans=viewonly:0";; *) echo "ans=viewonly:1";; esac
  exit 0;;
esac
port=
prev=
for a in "$@"; do [ "$prev" = "-rfbport" ] && port="$a"; prev="$a"; done
echo "$*" >> "$D/x11vnc.log"
echo "$$" > "$D/x11vnc.pid"
if [ -n "$port" ] && [ -e "$D/vnc-port-taken" ]; then exit 1; fi
# `autoport-lost`: how many more free ports are taken before it listens.
lost=$(cat "$D/autoport-lost" 2>/dev/null || echo 0)
if [ -z "$port" ] && [ "$lost" -gt 0 ]; then echo $((lost - 1)) > "$D/autoport-lost"; exit 1; fi
[ -z "$port" ] && port=$(cat "$D/next-vnc-port")
echo "PORT=$port"
exec sleep 600
"#,
        );
        let bridge = script(
            "nanoded",
            r#"echo "$*" >> "$D/bridge.log"
echo READY
exec sleep 600
"#,
        );
        let openbox = script("openbox", "exec sleep 600\n");
        let xprop = script(
            "xprop",
            "echo '_NET_SUPPORTING_WM_CHECK(WINDOW): window id # 0x1'\n",
        );
        let run_dir = dir.path().join("run");
        std::fs::create_dir(&run_dir).expect("run");
        let setup = Setup {
            xvfb,
            openbox,
            x11vnc,
            xdotool: PathBuf::from("/bin/true"),
            xprop,
            novnc: dir.path().to_owned(),
            bridge,
            home: dir.path().to_owned(),
            run_dir,
        };
        let desktop = Desktop::with_setup(Runner::new(None), dir.path(), Ok(setup));
        let reports = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&reports);
        desktop.report_to(move |s| sink.lock().unwrap().push(s));
        let fake = Self {
            dir,
            desktop,
            reports,
        };
        fake.set("next-display", "50");
        fake.set("next-vnc-port", "6001");
        fake
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn set(&self, name: &str, value: &str) {
        std::fs::write(self.path(name), value).expect("write");
    }

    fn touch(&self, name: &str) {
        self.set(name, "");
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.path(name)).unwrap_or_default()
    }

    fn pid(&self, name: &str) -> Pid {
        Pid::from_raw(self.read(name).trim().parse().expect("a pid"))
    }

    /// The group the desktop recorded, if any.
    fn recorded(&self) -> Option<Pid> {
        std::fs::read_to_string(self.path("run/desktop.pid"))
            .ok()?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
            .map(Pid::from_raw)
    }

    fn reports(&self) -> Vec<(bool, ControlHolder, String)> {
        self.reports
            .lock()
            .unwrap()
            .iter()
            .map(|s| (s.running, s.control.clone(), s.reason.clone()))
            .collect()
    }

    /// Waits until a group other than `not` is recorded.
    async fn recorded_other(&self, not: Option<Pid>) -> Pid {
        until("a group to be recorded", || {
            self.recorded().filter(|g| Some(*g) != not)
        })
        .await
    }
}

/// Waits until `f` gives `Some`.
async fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + SOON;
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Waits until no process is left in group `pgid`.
async fn gone(pgid: Pid) {
    until("the group to be gone", || {
        killpg(pgid, None).is_err().then_some(())
    })
    .await;
}

#[test]
fn a_click_moves_then_clicks() {
    let args = xdotool_args(&Input::Click {
        x: 10,
        y: 20,
        button: Button::Right,
        count: 2,
    });
    assert_eq!(args, ["mousemove", "10", "20", "click", "--repeat", "2", "3"]);
}

#[test]
fn text_that_starts_with_a_dash_is_text() {
    let args = xdotool_args(&Input::Type {
        text: "--help".into(),
    });
    assert_eq!(args.last().unwrap(), "--help");
    assert!(args.contains(&"--".to_owned()));
}

#[test]
fn sizes_are_checked() {
    assert_eq!(check_size(None, None), Ok(None));
    assert_eq!(check_size(Some(1024), Some(768)), Ok(Some((1024, 768))));
    assert!(check_size(Some(1024), None).is_err());
    assert!(check_size(Some(10), Some(768)).is_err());
    assert!(check_size(Some(1024), Some(100_000)).is_err());
}

/// What `xprop -root _NET_CLIENT_LIST` printed under openbox 3.6 on the
/// sandbox image's Xvfb: with no window, with Chromium open, and with no
/// window manager at all.
#[test]
fn a_screen_is_bare_when_the_window_manager_lists_no_window() {
    assert!(lists_no_window("_NET_CLIENT_LIST(WINDOW): window id # \n"));
    assert!(lists_no_window(
        "_NET_CLIENT_LIST:  no such atom on any window.\n"
    ));
    assert!(!lists_no_window(
        "_NET_CLIENT_LIST(WINDOW): window id # 0x400002\n"
    ));
    assert!(!lists_no_window(
        "_NET_CLIENT_LIST(WINDOW): window id # 0x400002, 0x600004\n"
    ));
}

#[test]
fn the_environment_file_exports_the_display() {
    assert_eq!(env_text(":3"), "export DISPLAY=:3\n");
}

#[test]
fn the_web_path_is_not_in_debug_output() {
    let started = Started {
        screen: Screen {
            display: ":1".into(),
            width: 1,
            height: 1,
        },
        web_port: 1,
        web_path: Secret::new("/fake-path-segment-0000000000000001/"),
    };
    assert!(!format!("{started:?}").contains("fake-path"));
}

#[tokio::test]
async fn input_is_refused_while_the_user_has_control() {
    let screen = Screen {
        display: ":99".into(),
        width: 10,
        height: 10,
    };
    let desktop = Desktop::attached(Runner::new(None), Path::new("/"), screen);
    desktop.set_holder_for_test(ControlHolder::User);
    let refused = desktop.input(Input::Move { x: 1, y: 1 }).await;
    assert!(matches!(refused, Err(DesktopError::UserHasControl)));
}

#[tokio::test]
async fn a_desktop_that_is_not_running_takes_no_input() {
    let desktop = Desktop::new(Runner::new(None), Path::new("/"));
    assert!(matches!(
        desktop.input(Input::Move { x: 1, y: 1 }).await,
        Err(DesktopError::Unavailable(_))
    ));
    assert!(matches!(
        desktop.ensure(None).await,
        Err(DesktopError::Unavailable(_))
    ));
    assert!(desktop.unavailable().is_some());
    assert!(!desktop.info().running);
}

fn attached() -> (Desktop, Arc<Mutex<Vec<DesktopState>>>) {
    let screen = Screen {
        display: ":99".into(),
        width: 10,
        height: 10,
    };
    let desktop = Desktop::attached(Runner::new(None), Path::new("/"), screen);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    desktop.report_to(move |s| sink.lock().unwrap().push(s));
    (desktop, seen)
}

/// Control changes are reported, and repeating one changes nothing.
#[tokio::test]
async fn changes_of_hands_are_reported_once() {
    let (desktop, seen) = attached();
    desktop.control(ControlHolder::User).await.expect("control");
    desktop.control(ControlHolder::User).await.expect("control");
    assert_eq!(desktop.holder(), ControlHolder::User);
    assert!(matches!(
        desktop.input(Input::Move { x: 1, y: 1 }).await,
        Err(DesktopError::UserHasControl)
    ));
    desktop.control(ControlHolder::Agent).await.expect("control");
    let seen = seen.lock().unwrap().clone();
    assert_eq!(
        seen.iter()
            .map(|s| (s.running, s.control.clone()))
            .collect::<Vec<_>>(),
        [(true, ControlHolder::User), (true, ControlHolder::Agent)]
    );
}

/// With no desktop running the user cannot take control (it would outlive
/// every stop); handing it to the agent succeeds and changes nothing.
#[tokio::test]
async fn the_user_takes_control_only_of_a_running_desktop() {
    let desktop = Desktop::new(Runner::new(None), Path::new("/"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    desktop.report_to(move |s: DesktopState| sink.lock().unwrap().push(s));
    assert!(matches!(
        desktop.control(ControlHolder::User).await,
        Err(DesktopError::Unavailable(_))
    ));
    assert_eq!(desktop.holder(), ControlHolder::Agent);
    desktop.control(ControlHolder::Agent).await.expect("control");
    desktop.stop("stopped").await;
    assert!(seen.lock().unwrap().is_empty());
}

/// A stop hands control back to the agent, whatever ran, and says so.
#[tokio::test]
async fn every_stop_hands_control_back() {
    let (desktop, seen) = attached();
    desktop.control(ControlHolder::User).await.expect("control");
    desktop.stop("stopped").await;
    assert_eq!(desktop.holder(), ControlHolder::Agent);
    let last = seen.lock().unwrap().last().cloned().expect("a report");
    assert_eq!(last.control, ControlHolder::Agent);
    assert_eq!(last.reason, "stopped");
}

/// Held for a pause, the desktop starts neither for the control plane nor
/// for a tool, until released.
#[tokio::test]
async fn a_held_desktop_does_not_start_until_released() {
    let f = Fake::new();
    f.desktop.hold();
    assert!(matches!(
        f.desktop.start(None).await,
        Err(DesktopError::Failed(_))
    ));
    assert!(matches!(
        f.desktop.ensure(None).await,
        Err(DesktopError::Failed(_))
    ));
    assert!(!f.desktop.info().running);
    assert_eq!(f.recorded(), None, "a held desktop started a display server");
    f.desktop.release();
    let started = f.desktop.start(None).await.expect("start");
    assert_eq!(started.screen.display, ":50");
    let pgid = f.recorded().expect("group");
    // Held while it runs: a tool is refused too, until the kill ends it.
    f.desktop.hold();
    assert!(matches!(
        f.desktop.ensure(None).await,
        Err(DesktopError::Failed(_))
    ));
    f.desktop.kill_now();
    f.desktop.stop("pause").await;
    gone(pgid).await;
    assert_eq!(
        f.reports(),
        [
            (true, ControlHolder::Agent, "started".to_owned()),
            (false, ControlHolder::Agent, "pause".to_owned())
        ]
    );
}

/// A kill during a start ends it at once and leaves nothing; the group is
/// recorded from the moment its leader runs, so a daemon killed meanwhile
/// leaves it to the next one.
#[tokio::test]
async fn a_kill_ends_a_start_in_progress_at_once() {
    let f = Fake::new();
    f.touch("xvfb-hangs");
    let desktop = f.desktop.clone();
    let start = tokio::spawn(async move { desktop.start(None).await });
    let pgid = f.recorded_other(None).await;
    f.desktop.kill_now();
    let result = tokio::time::timeout(SOON, start)
        .await
        .expect("the start ends at once")
        .expect("join");
    assert!(matches!(result, Err(DesktopError::Failed(_))), "{result:?}");
    f.desktop.stop("pause").await;
    gone(pgid).await;
    assert!(!f.desktop.info().running);
    assert_eq!(f.recorded(), None);
    assert!(f.reports().is_empty(), "{:?}", f.reports());
}

/// A stop, or a kill, while the display server is being started again
/// takes effect at once, and ends the new set too.
async fn stop_during_a_restart(kill_first: bool) {
    let f = Fake::new();
    f.desktop.start(None).await.expect("start");
    let first = f.recorded().expect("group");
    f.touch("xvfb-hangs");
    kill(first, Signal::SIGKILL).expect("kill the display server");
    let second = f.recorded_other(Some(first)).await;
    let stop = async {
        if kill_first {
            f.desktop.kill_now();
        }
        f.desktop.stop("stopped").await;
    };
    tokio::time::timeout(SOON, stop)
        .await
        .expect("the stop is not held up by the restart");
    gone(second).await;
    gone(first).await;
    assert_eq!(
        f.reports().last().cloned(),
        Some((false, ControlHolder::Agent, "stopped".to_owned()))
    );
}

#[tokio::test]
async fn a_stop_during_a_restart_of_the_display_is_at_once() {
    stop_during_a_restart(false).await;
}

#[tokio::test]
async fn a_kill_during_a_restart_of_the_display_is_at_once() {
    stop_during_a_restart(true).await;
}

/// A part started again takes a free port or display when its own was
/// taken meanwhile; the web port and path stay, and the agent's
/// environment follows the display.
#[tokio::test]
async fn a_restart_takes_what_is_free_and_keeps_the_web_port() {
    let f = Fake::new();
    let started = f.desktop.start(None).await.expect("start");
    assert!(f.read("bridge.log").contains("--vnc-port 6001"));

    f.touch("vnc-port-taken");
    f.set("next-vnc-port", "6002");
    kill(f.pid("x11vnc.pid"), Signal::SIGKILL).expect("kill the VNC server");
    until("the bridge to use the new VNC port", || {
        f.read("bridge.log").contains("--vnc-port 6002").then_some(())
    })
    .await;
    assert_eq!(f.desktop.start(None).await.expect("start"), started);

    let first = f.recorded().expect("group");
    f.touch("display-taken");
    f.set("next-display", "51");
    kill(first, Signal::SIGKILL).expect("kill the display server");
    until("the desktop to move to display :51", || {
        f.desktop.screen().filter(|s| s.display == ":51").map(|_| ())
    })
    .await;
    let moved = f.desktop.start(None).await.expect("start");
    assert_eq!(moved.screen.display, ":51");
    assert_eq!(moved.web_port, started.web_port);
    assert_eq!(moved.web_path, started.web_path);
    assert_eq!(
        f.read("run/desktop.env"),
        "export DISPLAY=:51\n",
        "the agent's environment follows the display"
    );
    // Restarts are not changes of state.
    assert_eq!(f.reports().len(), 1, "{:?}", f.reports());
    let second = f.recorded().expect("group");
    f.desktop.stop("stopped").await;
    gone(second).await;
}

/// Another desktop on the host can take the port x11vnc found free before
/// it listens: the start asks again, a few times, before it fails.
#[tokio::test]
async fn a_start_asks_again_for_a_free_vnc_port() {
    let f = Fake::new();
    f.set("autoport-lost", "2");
    f.desktop.start(None).await.expect("start");
    assert_eq!(f.read("x11vnc.log").lines().count(), 3);
    f.desktop.stop("stopped").await;

    f.set("autoport-lost", "99");
    assert!(matches!(
        f.desktop.start(None).await,
        Err(DesktopError::Failed(_))
    ));
    assert_eq!(f.read("x11vnc.log").lines().count(), 6);
    assert_eq!(f.recorded(), None);
}

/// A change of hands that waits on the VNC server while the desktop gives
/// up must not be the last word: the last report says the desktop is gone.
#[tokio::test]
async fn control_never_reports_a_desktop_that_gave_up_as_running() {
    let f = Fake::new();
    f.desktop.start(None).await.expect("start");
    let pgid = f.recorded().expect("group");
    f.set("remote-delay", "2");
    let desktop = f.desktop.clone();
    let control = tokio::spawn(async move { desktop.control(ControlHolder::User).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    f.touch("xvfb-fails");
    kill(pgid, Signal::SIGKILL).expect("kill the display server");
    let _ = control.await.expect("join");
    until("the desktop to give up", || {
        f.reports()
            .iter()
            .any(|r| r.2.starts_with("failed"))
            .then_some(())
    })
    .await;
    let last = f.reports().last().cloned().expect("a report");
    assert!(
        !last.0,
        "the last report says the desktop runs: {:?}",
        f.reports()
    );
    assert_eq!(last.1, ControlHolder::Agent);
    assert!(!f.desktop.info().running);
}
