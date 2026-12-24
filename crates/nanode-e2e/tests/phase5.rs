//! Phase 5's exit tests (docs/specs/p5-overview.md, "The exit tests";
//! docs/specs/p5-e2e.md). Fake for every vendor (the model is scripted,
//! Supabase Auth, GitHub, S3 and Apple's push service are fakes) and real
//! for the screen: a real X display (Xvfb), window manager (openbox), VNC
//! server (x11vnc), Chromium, ffmpeg and ffprobe run on this computer under
//! the local provider, with the real control plane, `nanoded`, Pi, git
//! and Postgres. The client is the real `nanode` binary wherever the phone
//! would act; the harness's own VNC client stands in for the phone's
//! viewer. Run as root, the agent (and so the whole screen) runs as
//! `nobody`.
//!
//! Each test skips, saying why, when a screen program is missing.

use std::time::Duration;

use base64::Engine as _;
use nanode_e2e::procs::{self, Proc};
use nanode_e2e::screen::{self, Frame, Vnc};
use nanode_e2e::{DEFAULT_BRANCH, Options, REPO_OWNER, System, screen_or_skip, system_or_skip};
use nanode_fakes::anthropic::script;
use serde_json::{Value, json};
use tokio::time::Instant;
use uuid::Uuid;

/// The longest one scripted turn may take, a browser's first start
/// included. Turns take seconds; this only stops a broken run from hanging.
const TURN_LIMIT: Duration = Duration::from_secs(180);

/// The longest a thread may take to reach a state once it is due.
const STATE_LIMIT: Duration = Duration::from_secs(60);

/// How long a desktop state change may take to reach the event log.
const EVENT_LIMIT: Duration = Duration::from_secs(30);

/// Sleep intervals that keep a thread awake through a test.
const AWAKE: (u64, u64) = (600, 3600);

/// The desktop's size when nothing asks for another (`nanoded`'s
/// `desktop::DEFAULT_SIZE`), which is also the recording's frame size.
const SCREEN: (u32, u32) = (1280, 800);

/// The repository of the video test, holding one web page.
const SITE: &str = "site";

/// The page before the agent changes it: red, saying so.
const PAGE: &str = "<!doctype html>\n<html><head><title>Status page</title>\n\
<style>html, body { margin: 0; height: 100%; background: #c01010; color: #fff; font: 48px sans-serif; }</style>\n\
</head><body><h1 id=\"status\">Before the change</h1></body></html>\n";

/// The options of every test here: the reaper ticks often (pauses come
/// within a fraction of a second of being due) and, as root, the agent
/// runs as `nobody`.
fn options() -> Options {
    Options {
        agent_user: nanode_e2e::system::running_as_root().then(|| "nobody".to_owned()),
        ..Options::sleepy()
    }
}

/// Prints what was real and what was fake in this test.
fn say_what_is_real(name: &str, sys: &System) {
    let browser = screen::chromium()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    eprintln!(
        "{name}: real: Postgres, the control plane, nanoded, Pi, git, the local provider and its proxy, \
         Xvfb, openbox, x11vnc, the web bridge, Chromium ({browser}), ffmpeg, ffprobe, the nanode CLI; \
         fake: the model (scripted), Supabase Auth, GitHub, S3, APNs; the VNC viewer is the test's own{}",
        sys.root_note()
    );
}

/// A loopback port nothing listens on now.
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .expect("a free port")
}

/// An event with its time, as the database holds it.
#[derive(Debug, Clone)]
struct Timed {
    ts: chrono::DateTime<chrono::Utc>,
    event_type: String,
    data: Value,
}

async fn timed_events(sys: &System, thread: Uuid) -> Vec<Timed> {
    sqlx::query_as::<_, (chrono::DateTime<chrono::Utc>, String, Value)>(
        "SELECT ts, type, data FROM events WHERE thread_id = $1 ORDER BY seq",
    )
    .bind(thread)
    .fetch_all(&sys.db.pool)
    .await
    .expect("reading events")
    .into_iter()
    .map(|(ts, event_type, data)| Timed { ts, event_type, data })
    .collect()
}

/// The completed tool calls of the thread after `after`, as `(tool,
/// status, output text)`.
async fn tool_calls(sys: &System, thread: Uuid, after: i64) -> Vec<(String, String, String)> {
    sys.stored_events(thread)
        .await
        .into_iter()
        .filter(|e| {
            e.seq > after && e.event_type == "item.completed" && e.data["item"]["kind"] == "tool_call"
        })
        .map(|e| {
            let item = &e.data["item"];
            (
                item["tool"].as_str().unwrap_or("").to_owned(),
                item["status"].as_str().unwrap_or("").to_owned(),
                item["output"]["text"].as_str().unwrap_or("").to_owned(),
            )
        })
        .collect()
}

/// The output of the `n`th (from 0) completed call of `tool` after `after`.
async fn output_of(sys: &System, thread: Uuid, after: i64, tool: &str, n: usize) -> (String, String) {
    let calls = tool_calls(sys, thread, after).await;
    calls
        .iter()
        .filter(|(t, _, _)| t == tool)
        .nth(n)
        .map(|(_, status, out)| (status.clone(), out.clone()))
        .unwrap_or_else(|| panic!("no call {n} of {tool} after seq {after}; calls: {calls:#?}"))
}

/// `nanode run --repo acme/<repo> <prompt>`: a new thread whose first turn
/// ends completed. Returns the thread.
async fn run_new(sys: &System, repo: &str, prompt: &str) -> Uuid {
    let out = sys
        .run_nanode(
            &sys.device,
            &["run", "--repo", &format!("{REPO_OWNER}/{repo}"), "--json", prompt],
            TURN_LIMIT,
        )
        .await;
    assert_eq!(
        out.code(),
        0,
        "nanode run: {}\nstdout:\n{}",
        out.stderr,
        out.stdout()
    );
    let first = out.records().ops("event").first().cloned().expect("an event");
    first["event"]["thread_id"]
        .as_str()
        .and_then(|t| Uuid::parse_str(t).ok())
        .expect("an event names its thread")
}

/// `nanode send` and waits for the turn it starts to complete. Returns the
/// message's `seq`.
async fn send_turn(sys: &System, thread: Uuid, prompt: &str) -> i64 {
    let out = sys
        .run_nanode(
            &sys.device,
            &["send", &thread.to_string(), prompt, "--json"],
            TURN_LIMIT,
        )
        .await;
    assert_eq!(out.code(), 0, "nanode send: {}", out.stderr);
    let seq = out
        .records()
        .0
        .first()
        .and_then(|r| r["seq"].as_i64())
        .expect("send prints its seq");
    let done = sys
        .wait_stored_event(thread, TURN_LIMIT, "a turn.completed", |e| {
            e.event_type == "turn.completed" && e.seq > seq
        })
        .await;
    assert_eq!(done.data["status"], "completed", "{:?}", done.data);
    seq
}

/// `nanode <args> --json` on the system's device; its one record.
async fn cli(sys: &System, args: &[&str]) -> Value {
    let mut all: Vec<&str> = args.to_vec();
    all.push("--json");
    let out = sys.run_nanode(&sys.device, &all, Duration::from_secs(90)).await;
    assert_eq!(out.code(), 0, "nanode {args:?}: {}", out.stderr);
    out.records().0.first().cloned().unwrap_or(Value::Null)
}

/// The newest `desktop.state` event of the thread, waiting until `pick`
/// accepts one after `after`.
async fn desktop_state_after(
    sys: &System,
    thread: Uuid,
    after: i64,
    what: &str,
    pick: impl Fn(&Value) -> bool,
) -> i64 {
    sys.wait_stored_event(thread, EVENT_LIMIT, what, |e| {
        e.seq > after && e.event_type == "desktop.state" && pick(&e.data)
    })
    .await
    .seq
}

fn last_seq(events: &[nanode_e2e::StoredEvent]) -> i64 {
    events.last().map_or(0, |e| e.seq)
}

/// The thread's one machine directory and its process group.
async fn machine_of(sys: &System, thread: Uuid) -> (std::path::PathBuf, Option<i32>) {
    let machine = sys.only_machine(thread).await;
    let dir = sys.machine_dir(&machine);
    let group = procs::machine_group(&dir);
    (dir, group)
}

fn list(procs: &[Proc]) -> String {
    procs.iter().map(|p| format!("\n  {p}")).collect()
}

/// The directories the machine's running browser holds outside the
/// machine (see [`procs::browser_temp_dirs`]); there is one.
fn browser_dirs(dir: &std::path::Path, group: Option<i32>) -> Vec<std::path::PathBuf> {
    let running = procs::screen_processes(dir, group);
    let dirs = procs::browser_temp_dirs(&running);
    assert!(!dirs.is_empty(), "the browser's directories:{}", list(&running));
    dirs
}

/// Checks the browser left none of `dirs` behind, a link included.
fn assert_gone(dirs: &[std::path::PathBuf]) {
    let left: Vec<&std::path::PathBuf> = dirs
        .iter()
        .filter(|d| std::fs::symlink_metadata(d).is_ok())
        .collect();
    assert!(left.is_empty(), "the browser left {left:?}");
}

/// Stops the system and checks that it left nothing: no process that
/// belonged to any of its machines (or anything else under its directory),
/// and no directory.
async fn stop_and_check_clean(sys: System) {
    let dir = sys.dir();
    sys.stop().await;
    let left = procs::processes_of(&dir, None);
    assert!(left.is_empty(), "processes left behind:{}", list(&left));
    assert!(!dir.exists(), "{} is left behind", dir.display());
}

// ---- The video ------------------------------------------------------------

/// What the agent of the video test is asked to do, the web server on
/// `port`.
fn video_prompt(port: u16) -> String {
    let url = format!("http://127.0.0.1:{port}/index.html");
    let open = json!({ "url": url }).to_string();
    let eval = json!({
        "expression": "document.getElementById('status').textContent + ' on ' + getComputedStyle(document.body).backgroundColor"
    })
    .to_string();
    format!(
        "Change the status page to say the change is done, and send me a video of it.\n\n{}",
        script(&[
            &format!(
                "say: I'll serve the page first.\n\
                 bash: nohup python3 -m http.server {port} --bind 127.0.0.1 > /dev/null 2>&1 &\n\
                 | echo $! > .server.pid\n\
                 | for i in $(seq 1 200); do curl -sf -o /dev/null {url} && break; sleep 0.05; done\n\
                 | curl -sf {url} | grep -o 'Before the change'"
            ),
            "tool: record_screen {\"action\": \"start\"}",
            &format!("tool: browser_open {open}"),
            "tool: browser_snapshot {}",
            "bash: sleep 1 && sed -i 's/#c01010/#10a010/; s/Before the change/After the change/' index.html \
             && grep -o 'After the change' index.html",
            &format!("tool: browser_open {open}"),
            "tool: browser_snapshot {}",
            &format!("tool: browser_eval {eval}"),
            "bash: sleep 1",
            "tool: record_screen {\"action\": \"stop\", \"title\": \"The status page after the change\"}",
            "echo-result\nbash: kill $(cat .server.pid) && rm .server.pid",
            "say: The page says the change is done; the video shows it.",
        ])
    )
}

/// The colour a frame of the recording shows in the middle of the screen,
/// where the page's body is: `R` the page before the change, `G` after,
/// `.` anything else (the empty desktop before the browser opened).
fn page_colour(frame: &Frame) -> char {
    let (w, h) = (frame.width, frame.height);
    let (r, g, b) = screen::mean_colour(frame, w / 4..w * 3 / 4, h * 2 / 5..h * 4 / 5);
    if r > 140 && g < 90 && b < 90 {
        'R'
    } else if g > 110 && r < 90 && b < 90 {
        'G'
    } else {
        '.'
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_sends_a_video() {
    const NAME: &str = "the_agent_sends_a_video";
    screen_or_skip!(NAME);
    let sys = system_or_skip!(NAME, options());
    say_what_is_real(NAME, &sys);
    let began = Instant::now();
    sys.github
        .create_repo(REPO_OWNER, SITE, DEFAULT_BRANCH, &[("index.html", PAGE)])
        .expect("creating acme/site");
    // A repository made after linking is seen once the user links again.
    sys.link_github(&sys.user, &sys.github_user)
        .await
        .expect("linking again for acme/site");

    let thread = run_new(&sys, SITE, &video_prompt(free_port())).await;
    let turn_ms = sys
        .stored_events(thread)
        .await
        .iter()
        .rev()
        .find(|e| e.event_type == "turn.completed")
        .and_then(|e| e.data["duration_ms"].as_u64())
        .expect("the turn's length");

    // The agent really served the page, edited it and read the new text
    // back by element after reloading.
    let (status, served) = output_of(&sys, thread, 0, "bash", 0).await;
    assert_eq!((status.as_str(), served.trim()), ("ok", "Before the change"));
    let (status, before) = output_of(&sys, thread, 0, "browser_snapshot", 0).await;
    assert_eq!(status, "ok", "{before}");
    assert!(
        before.contains("Before the change") && !before.contains("After"),
        "{before}"
    );
    let (_, edited) = output_of(&sys, thread, 0, "bash", 1).await;
    assert_eq!(edited.trim(), "After the change");
    let (status, after) = output_of(&sys, thread, 0, "browser_snapshot", 1).await;
    assert_eq!(status, "ok", "{after}");
    assert!(
        after.contains("After the change") && !after.contains("Before"),
        "{after}"
    );
    let (status, evaluated) = output_of(&sys, thread, 0, "browser_eval", 0).await;
    assert_eq!(status, "ok", "{evaluated}");
    assert!(
        evaluated.contains("After the change on rgb(16, 160, 16)"),
        "{evaluated}"
    );
    let (status, stopped) = output_of(&sys, thread, 0, "record_screen", 1).await;
    assert_eq!(status, "ok", "{stopped}");
    eprintln!("{NAME}: record_screen stop answered the agent: {stopped}");

    // The video reached the thread as an artifact, with no storage path.
    let events = timed_events(&sys, thread).await;
    let created: Vec<&Timed> = events
        .iter()
        .filter(|e| e.event_type == "artifact.created")
        .collect();
    assert_eq!(created.len(), 1, "one artifact: {created:?}");
    let artifact = &created[0].data;
    let artifact_id = artifact["artifact_id"]
        .as_str()
        .expect("an artifact id")
        .to_owned();
    assert_eq!(artifact["kind"], "video", "{artifact}");
    assert_eq!(artifact["mime"], "video/mp4", "{artifact}");
    assert_eq!(artifact["stored"], true, "{artifact}");
    assert_eq!(
        artifact["title"], "The status page after the change",
        "{artifact}"
    );
    assert!(artifact["url"].is_null(), "{artifact}");
    assert!(
        stopped.contains(&artifact_id),
        "the agent is told the artifact id: {stopped}"
    );
    let expires = artifact["expires_at"]
        .as_str()
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .expect("a video expires");
    let days = (expires.with_timezone(&chrono::Utc) - created[0].ts).num_days();
    assert!((29..=30).contains(&days), "kept 30 days: {artifact}");
    let all_text: String = events.iter().map(|e| e.data.to_string()).collect();
    assert!(!all_text.contains("artifacts/"), "no storage path in any event");
    assert!(
        !all_text.contains("X-Amz-Signature"),
        "no signed URL in any event"
    );

    // The client lists it and downloads it through the API.
    let listed = cli(&sys, &["artifacts", &thread.to_string()]).await;
    assert_eq!(listed["artifact_id"], artifact_id.as_str(), "{listed}");
    assert_eq!(listed["kind"], "video");
    let downloads = sys.dir().join("downloads");
    std::fs::create_dir_all(&downloads).expect("a download directory");
    let file = downloads.join("video.mp4");
    let got = cli(
        &sys,
        &[
            "artifact",
            &thread.to_string(),
            &artifact_id,
            "-o",
            &file.display().to_string(),
        ],
    )
    .await;
    let bytes = std::fs::read(&file).expect("the downloaded video");
    assert_eq!(got["bytes"].as_u64(), Some(bytes.len() as u64), "{got}");
    assert_eq!(artifact["bytes"].as_u64(), Some(bytes.len() as u64), "{artifact}");
    let key = format!("artifacts/{}/{thread}/{artifact_id}", sys.user.id);
    assert_eq!(
        sys.s3.object(&key).map(|b| b.to_vec()),
        Some(bytes.clone()),
        "the bytes stored are the bytes downloaded"
    );

    // H.264 in MP4, the screen's size, index first, as long as recorded.
    let facts = screen::probe(&file).await.expect("ffprobe");
    eprintln!("{NAME}: ffprobe: {facts:?}");
    assert_eq!(facts.codec, "h264", "{facts:?}");
    assert_eq!(facts.pixel_format, "yuv420p", "{facts:?}");
    assert!(facts.container.split(',').any(|c| c == "mp4"), "{facts:?}");
    assert_eq!((facts.width, facts.height), SCREEN, "{facts:?}");
    assert!(
        screen::index_first(&bytes),
        "+faststart: boxes {:?}",
        screen::top_level_boxes(&bytes)
    );
    // How long the recording ran, by the times of the events of the two
    // record_screen calls: from the start call's end to the stop call's
    // beginning, within the time the stop call itself took.
    let record_items: Vec<&Timed> = events
        .iter()
        .filter(|e| {
            e.data["item"]["kind"] == "tool_call"
                && e.data["item"]["tool"] == "record_screen"
                && (e.event_type == "item.completed" || e.event_type == "item.started")
        })
        .collect();
    let at = |event_type: &str, n: usize| {
        record_items
            .iter()
            .filter(|e| e.event_type == event_type)
            .nth(n)
            .map(|e| e.ts)
            .unwrap_or_else(|| panic!("record_screen {event_type} {n}: {record_items:?}"))
    };
    let shortest = (at("item.started", 1) - at("item.completed", 0)).num_milliseconds() as f64 / 1000.0;
    let longest = (at("item.completed", 1) - at("item.started", 0)).num_milliseconds() as f64 / 1000.0;
    let duration = artifact["duration_ms"].as_u64().expect("a video's length") as f64 / 1000.0;
    eprintln!(
        "{NAME}: video {:.2} s (event says {duration:.2} s); recorded between {shortest:.2} and {longest:.2} s; turn {turn_ms} ms",
        facts.seconds
    );
    assert!(shortest >= 2.0, "two one-second holds were recorded: {shortest}");
    assert!(
        facts.seconds >= shortest - 0.5 && facts.seconds <= longest + 0.5,
        "the video lasts {} s, recorded between {shortest} and {longest} s",
        facts.seconds
    );
    assert!(
        (facts.seconds - duration).abs() < 1.0,
        "{} vs {duration}",
        facts.seconds
    );

    // Frames in order: the red page before the edit, then the green page
    // after the reload, never red again.
    let frames = screen::frames(&file, 4, 64, 40).await.expect("frames");
    let colours: String = frames.iter().map(page_colour).collect();
    eprintln!("{NAME}: page colour by quarter second: {colours}");
    let first_green = colours.find('G').expect("a frame after the change");
    let last_red = colours.rfind('R').expect("a frame before the change");
    assert!(last_red < first_green, "red before green: {colours}");
    assert!(
        colours[..last_red].contains('R'),
        "the page before the change was held: {colours}"
    );
    assert!(
        colours.ends_with('G'),
        "the video ends on the changed page: {colours}"
    );

    // The recorder and the server are gone; the desktop and browser stay
    // until the thread pauses.
    let (dir, group) = machine_of(&sys, thread).await;
    let screen_procs = procs::screen_processes(&dir, group);
    assert!(
        !screen_procs.iter().any(|p| p.screen_part() == Some("recorder")),
        "no recorder after stop:{}",
        list(&screen_procs)
    );
    let left = procs::processes_of(&dir, group);
    assert!(
        !left.iter().any(|p| p.cmdline.contains("http.server")),
        "the agent stopped its server:{}",
        list(&left)
    );

    let outside = browser_dirs(&dir, group);
    sys.set_sleep_intervals(1, AWAKE.1).await;
    sys.wait_state(thread, "warm", STATE_LIMIT).await;
    let left = procs::screen_processes(&dir, group);
    assert!(
        left.is_empty(),
        "nothing of the screen after the pause:{}",
        list(&left)
    );
    assert_gone(&outside);
    eprintln!("{NAME}: {:.1} s", began.elapsed().as_secs_f64());
    stop_and_check_clean(sys).await;
}

// ---- Taking control ---------------------------------------------------------

/// The page of the take-control test: one text field with the focus,
/// filling the page, so a click anywhere on the page lands in it. It is
/// green while the page has the keyboard (keys typed then reach the field)
/// and red while it does not.
const FORM: &str = "data:text/html,<title>Form</title><input id=note aria-label=Note autofocus \
                    style=font-size:40px;width:100vw;height:100vh;box-sizing:border-box>\
                    <script>f=()=>note.style.background=document.hasFocus()?'rgb(16,160,16)':'rgb(192,16,16)';\
                    onfocus=onblur=f;f()</script>";

/// Waits until the viewer sees the form green: the page has the keyboard,
/// so keys that reach the browser go to the field. Each frame is a round
/// trip to the VNC server, which paces the wait.
async fn until_form_has_keyboard(vnc: &mut Vnc) {
    let deadline = Instant::now() + EVENT_LIMIT;
    loop {
        let frame = vnc.frame().await.expect("a frame");
        let colour = page_colour(&frame);
        if colour == 'G' {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the page never had the keyboard (the form shows {colour:?})"
        );
    }
}

/// The base64 PNGs of every image the model was sent in a tool result.
fn images_sent(call: &Value) -> Vec<String> {
    let mut found = Vec::new();
    fn walk(v: &Value, in_result: bool, found: &mut Vec<String>) {
        match v {
            Value::Object(map) => {
                let here = in_result || map.get("type").and_then(Value::as_str) == Some("tool_result");
                if here
                    && map.get("type").and_then(Value::as_str) == Some("image")
                    && let Some(data) = map
                        .get("source")
                        .and_then(|s| s.get("data"))
                        .and_then(Value::as_str)
                {
                    found.push(data.to_owned());
                }
                for x in map.values() {
                    walk(x, here, found);
                }
            }
            Value::Array(items) => items.iter().for_each(|x| walk(x, in_result, found)),
            _ => {}
        }
    }
    walk(call, false, &mut found);
    found
}

/// Where a viewer reaches the desktop, as the live-view URL tells it.
struct Endpoints {
    /// The page's own origin, as a browser sends it.
    origin: String,
    /// The bridge's WebSocket: the page's `path=` parameter on the page's
    /// host, as noVNC builds it.
    ws: String,
    /// A WebSocket path under the same proxy token that is not the
    /// bridge's.
    wrong: String,
}

/// The viewer's endpoints for a live-view URL
/// (`http://127.0.0.1:<port>/<token>/…/vnc.html?…&path=<token>/…`). Nothing
/// is assumed of the path below the proxy's token.
fn viewer_endpoints(live_view: &str) -> Endpoints {
    let url = url::Url::parse(live_view).expect("a live-view URL");
    let origin = url.origin().ascii_serialization();
    let path = url
        .query_pairs()
        .find(|(k, _)| k == "path")
        .map(|(_, v)| v.into_owned())
        .expect("the page is told where the WebSocket is");
    let token = url
        .path_segments()
        .and_then(|mut s| s.next())
        .expect("a token in the path")
        .to_owned();
    assert!(
        path.starts_with(&format!("{token}/")),
        "the WebSocket is under the page's proxy token: {live_view}"
    );
    let host = url
        .host_str()
        .zip(url.port())
        .map(|(h, p)| format!("{h}:{p}"))
        .expect("host and port");
    let wrong = format!("ws://{host}/{token}/not-{}/websockify", Uuid::new_v4().simple());
    Endpoints {
        origin,
        ws: format!("ws://{host}/{path}"),
        wrong,
    }
}

/// Whether the live view's page still answers.
async fn page_answers(url: &str) -> bool {
    let http = reqwest::Client::builder().no_proxy().build().expect("a client");
    match http.get(url).send().await {
        Ok(response) => response.status().is_success(),
        Err(_) => false,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_user_takes_control() {
    const NAME: &str = "the_user_takes_control";
    screen_or_skip!(NAME);
    let sys = system_or_skip!(NAME, options());
    say_what_is_real(NAME, &sys);
    let began = Instant::now();

    // The agent opens a page with a text field.
    let open = json!({ "url": FORM }).to_string();
    let thread = run_new(
        &sys,
        nanode_e2e::REPO_NAME,
        &format!(
            "Open the form.\n\n{}",
            script(&[
                &format!("tool: browser_open {open}"),
                "tool: screen_click {\"x\": 640, \"y\": 400}",
                "tool: browser_snapshot {}",
                "say: The form is open."
            ])
        ),
    )
    .await;
    let (status, form) = output_of(&sys, thread, 0, "browser_snapshot", 0).await;
    assert_eq!(status, "ok", "{form}");
    assert!(form.contains("textbox") && form.contains("Note"), "{form}");

    // The client asks for a live view; the URL answers with noVNC's page.
    let mark = last_seq(&sys.stored_events(thread).await);
    let view = cli(&sys, &["live-view", &thread.to_string()]).await;
    assert_eq!(view["kind"], "novnc_page", "{view}");
    let url = view["url"].as_str().expect("a URL").to_owned();
    assert!(url.starts_with("http://127.0.0.1:"), "the local provider's proxy");
    let http = reqwest::Client::builder().no_proxy().build().expect("a client");
    let page = http.get(&url).send().await.expect("the page");
    assert_eq!(page.status(), 200);
    assert!(
        page.text().await.unwrap_or_default().contains("noVNC"),
        "noVNC's page"
    );
    let events = sys.stored_events(thread).await;
    assert!(
        !events.iter().any(|e| e.data.to_string().contains(&url)),
        "the URL is in no event"
    );
    // The browser had already started the desktop: it is reported running.
    assert!(
        events
            .iter()
            .any(|e| e.event_type == "desktop.state" && e.data["running"] == true),
        "desktop.state running"
    );

    // A browser's WebSocket, sent with the page's origin as a browser sends
    // it, opens through the proxy where the page says; one to any other
    // path under the same proxy token is refused (the URL's path is the
    // credential, not the origin).
    let Endpoints {
        origin,
        ws: ws_url,
        wrong,
    } = viewer_endpoints(&url);
    assert_eq!(
        screen::websocket_status(&ws_url, Some(&origin))
            .await
            .expect("upgrade"),
        101
    );
    let refused = screen::websocket_status(&wrong, Some(&origin)).await;
    assert!(
        refused.as_ref().map_or(true, |status| *status != 101),
        "a WebSocket to another path under the token is refused: {refused:?}"
    );

    // The test's viewer: the RFB opening, then a whole frame of pixels.
    let mut vnc = Vnc::connect(&ws_url).await.expect("a VNC viewer");
    assert_eq!((u32::from(vnc.width), u32::from(vnc.height)), SCREEN, "{vnc:?}");
    let frame = vnc.frame().await.expect("a frame");
    assert!(
        frame.colours() > 2,
        "the frame shows the browser: {} colours",
        frame.colours()
    );

    // While the agent holds control the viewer's keys are dropped, though
    // the page has the keyboard (the agent clicked into it). The frame
    // asked for after them comes once x11vnc has read them.
    until_form_has_keyboard(&mut vnc).await;
    vnc.type_text("drop").await.expect("keys");
    vnc.frame().await.expect("a frame");

    // The user takes control, through the CLI as the phone would.
    let control = cli(&sys, &["control", &thread.to_string(), "user"]).await;
    assert_eq!(control["holder"], "user");
    let user_seq = desktop_state_after(&sys, thread, mark, "desktop.state control user", |d| {
        d["control"] == "user" && d["running"] == true
    })
    .await;
    let socket = sys.socket(Uuid::new_v4()).await;
    socket
        .send(json!({"op": "subscribe", "thread_id": thread, "after_seq": user_seq}))
        .await
        .expect("subscribing");
    let caught_up = socket
        .wait_for(EVENT_LIMIT, "caught_up", |m| m["op"] == "caught_up")
        .await
        .expect("caught_up");
    assert_eq!(
        caught_up["desktop"],
        json!({"running": true, "control": "user"}),
        "{caught_up}"
    );
    socket.close().await;
    // The user types into the field, which still has the keyboard.
    until_form_has_keyboard(&mut vnc).await;
    vnc.type_text("typed by user").await.expect("keys");
    vnc.frame().await.expect("a frame");

    // The agent's next look shows the text; its click is refused, its
    // screenshot is not.
    let shot_calls_before = sys.anthropic.message_calls().len();
    let after = send_turn(
        &sys,
        thread,
        &format!(
            "What does the form say now?\n\n{}",
            script(&[
                "tool: browser_snapshot {}",
                "tool: screen_screenshot {}",
                "tool: screen_click {\"x\": 640, \"y\": 400}",
                "echo-result",
            ])
        ),
    )
    .await;
    let (_, seen) = output_of(&sys, thread, after, "browser_snapshot", 0).await;
    assert!(
        seen.contains("\"typed by user\""),
        "the agent sees what the user typed: {seen}"
    );
    assert!(
        !seen.contains("drop"),
        "keys sent before control were dropped: {seen}"
    );
    let (status, shot) = output_of(&sys, thread, after, "screen_screenshot", 0).await;
    assert_eq!(status, "ok", "{shot}");
    let (status, refused) = output_of(&sys, thread, after, "screen_click", 0).await;
    assert_ne!(status, "ok", "{refused}");
    assert!(refused.contains("user_has_control"), "{refused}");
    eprintln!("{NAME}: the agent's click while the user holds control: {status}: {refused}");
    // The screenshot reached the model as an image of the stated size.
    let calls = sys.anthropic.message_calls();
    let images: Vec<String> = calls[shot_calls_before..]
        .iter()
        .flat_map(|c| images_sent(&c.body))
        .collect();
    assert!(!images.is_empty(), "the screenshot went to the model as an image");
    let png = base64::engine::general_purpose::STANDARD
        .decode(images.last().expect("an image"))
        .expect("base64");
    let shot_file = sys.dir().join("shot.png");
    std::fs::write(&shot_file, &png).expect("writing the screenshot");
    let shot_facts = screen::probe(&shot_file)
        .await
        .expect("ffprobe of the screenshot");
    assert_eq!(shot_facts.codec, "png", "{shot_facts:?}");
    assert!(
        shot.contains(&format!("{}×{}", shot_facts.width, shot_facts.height)),
        "the text states the image's size: {shot} vs {shot_facts:?}"
    );
    eprintln!(
        "{NAME}: the model received a {}x{} PNG screenshot",
        shot_facts.width, shot_facts.height
    );

    // Hand back: the viewer's keys are dropped again, the agent's click
    // works and the field holds what the user typed and nothing more.
    let control = cli(&sys, &["control", &thread.to_string(), "agent"]).await;
    assert_eq!(control["holder"], "agent");
    let agent_seq = desktop_state_after(&sys, thread, user_seq, "desktop.state control agent", |d| {
        d["control"] == "agent" && d["running"] == true
    })
    .await;
    until_form_has_keyboard(&mut vnc).await;
    vnc.type_text("late").await.expect("keys");
    vnc.frame().await.expect("a frame");
    let value = json!({ "expression": "document.getElementById('note').value" }).to_string();
    let after = send_turn(
        &sys,
        thread,
        &format!(
            "Click and read the field.\n\n{}",
            script(&[
                "tool: screen_click {\"x\": 640, \"y\": 400}",
                &format!("tool: browser_eval {value}"),
                "echo-result",
            ])
        ),
    )
    .await;
    let (status, clicked) = output_of(&sys, thread, after, "screen_click", 0).await;
    assert_eq!(status, "ok", "{clicked}");
    assert!(clicked.contains("Clicked at"), "{clicked}");
    let (status, read) = output_of(&sys, thread, after, "browser_eval", 0).await;
    assert_eq!(status, "ok", "{read}");
    assert!(
        read.contains("typed by user") && !read.contains("late") && !read.contains("drop"),
        "{read}"
    );

    // The thread pauses: the desktop stops and the URL stops answering.
    let (dir, group) = machine_of(&sys, thread).await;
    let outside = browser_dirs(&dir, group);
    sys.set_sleep_intervals(1, AWAKE.1).await;
    sys.wait_state(thread, "warm", STATE_LIMIT).await;
    desktop_state_after(&sys, thread, agent_seq, "desktop.state stopped", |d| {
        d["running"] == false
    })
    .await;
    assert!(
        !page_answers(&url).await,
        "the live view's page no longer answers"
    );
    assert!(
        screen::websocket_status(&ws_url, None)
            .await
            .map_or(true, |status| status != 101),
        "the live view's WebSocket no longer opens"
    );
    assert!(vnc.closed_within(EVENT_LIMIT).await, "the open viewer was cut");
    let left = procs::screen_processes(&dir, group);
    assert!(
        left.is_empty(),
        "nothing of the screen after the pause:{}",
        list(&left)
    );
    assert_gone(&outside);
    eprintln!("{NAME}: {:.1} s", began.elapsed().as_secs_f64());
    stop_and_check_clean(sys).await;
}

// ---- Nothing runs without a screen task -------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn nothing_runs_without_a_screen_task() {
    const NAME: &str = "nothing_runs_without_a_screen_task";
    screen_or_skip!(NAME);
    let sys = system_or_skip!(NAME, options());
    say_what_is_real(NAME, &sys);
    let began = Instant::now();

    // A thread that never uses a screen tool.
    let plain = run_new(
        &sys,
        nanode_e2e::REPO_NAME,
        &format!(
            "Note the work.\n\n{}",
            script(&[
                "bash: echo plain work > plain.txt && cat plain.txt",
                "say: Noted."
            ])
        ),
    )
    .await;
    let (plain_dir, plain_group) = machine_of(&sys, plain).await;
    let plain_procs = procs::processes_of(&plain_dir, plain_group);
    assert!(
        plain_procs.iter().any(|p| p.name.starts_with("nanoded")),
        "the machine's processes are found (its daemon at least):{}",
        list(&plain_procs)
    );
    let screen_procs = procs::screen_processes(&plain_dir, plain_group);
    assert!(
        screen_procs.is_empty(),
        "no screen without a screen task:{}",
        list(&screen_procs)
    );

    // A thread that uses the browser, the screen and the recorder.
    let open = json!({ "url": FORM }).to_string();
    let used = run_new(
        &sys,
        nanode_e2e::REPO_NAME,
        &format!(
            "Look at the form.\n\n{}",
            script(&[
                "tool: record_screen {\"action\": \"start\"}",
                &format!("tool: browser_open {open}"),
                "tool: screen_screenshot {}",
                "say: Seen.",
            ])
        ),
    )
    .await;
    let calls = tool_calls(&sys, used, 0).await;
    assert!(calls.iter().all(|(_, status, _)| status == "ok"), "{calls:#?}");
    let (used_dir, used_group) = machine_of(&sys, used).await;
    let running = procs::screen_processes(&used_dir, used_group);
    let parts: std::collections::BTreeSet<&str> = running.iter().filter_map(Proc::screen_part).collect();
    eprintln!(
        "{NAME}: while the screen thread is idle its machine runs:{}",
        list(&running)
    );
    for part in ["display", "window manager", "VNC server", "web bridge", "browser"] {
        assert!(parts.contains(part), "the {part} runs:{}", list(&running));
    }
    if let Some(agent) = sys.agent_user() {
        let wrong: Vec<Proc> = running.iter().filter(|p| p.uid != agent.uid).cloned().collect();
        assert!(
            wrong.is_empty(),
            "every screen process is {}'s:{}",
            agent.name,
            list(&wrong)
        );
    }
    // The other thread's machine still runs none of it.
    let screen_procs = procs::screen_processes(&plain_dir, plain_group);
    assert!(
        screen_procs.is_empty(),
        "the screen is the other machine's:{}",
        list(&screen_procs)
    );
    assert!(
        !sys.stored_events(plain)
            .await
            .iter()
            .any(|e| e.event_type == "desktop.state"),
        "the plain thread's desktop never changed"
    );

    // Both pause; neither has anything of a screen left.
    let outside = browser_dirs(&used_dir, used_group);
    sys.set_sleep_intervals(1, AWAKE.1).await;
    sys.wait_state(plain, "warm", STATE_LIMIT).await;
    sys.wait_state(used, "warm", STATE_LIMIT).await;
    for (thread, dir, group) in [(plain, &plain_dir, plain_group), (used, &used_dir, used_group)] {
        let left = procs::screen_processes(dir, group);
        assert!(
            left.is_empty(),
            "thread {thread}: nothing of a screen after the pause:{}",
            list(&left)
        );
    }
    assert_gone(&outside);
    let stopped = sys.stored_events(used).await;
    assert!(
        stopped
            .iter()
            .any(|e| e.event_type == "desktop.state" && e.data["running"] == false),
        "the screen thread's desktop is reported stopped"
    );
    eprintln!("{NAME}: {:.1} s", began.elapsed().as_secs_f64());
    stop_and_check_clean(sys).await;
}
