//! Recordings and shared pictures: what is published, once, and what is not.

use super::*;

/// The top-level MP4 boxes, in order.
fn mp4_boxes(bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 8 <= bytes.len() {
        let size = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        out.push(String::from_utf8_lossy(&bytes[at + 4..at + 8]).into_owned());
        if size < 8 {
            break;
        }
        at += size;
    }
    out
}

async fn ffprobe(file: &Path) -> Value {
    let out = tokio::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_name,pix_fmt,width,height:format=format_name,duration",
        ])
        .args(["-of", "json"])
        .arg(file)
        .output()
        .await
        .expect("ffprobe");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).expect("json")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recording_is_h264_mp4_of_its_length_published_once() {
    let bin = need_programs!();
    let display = display(1280, 800).await;
    let rig = rig(bin, &display, None, crate::record::MAX_DURATION).await;
    let site = web_server().await;
    rig.ok("browser.open", json!({ "url": format!("http://{site}/moving") }))
        .await;

    let e = rig.err("record.stop", json!({})).await;
    assert_eq!(e.code.as_str(), "invalid_request");
    let asked = Instant::now();
    rig.ok("record.start", json!({})).await;
    let started = Instant::now();
    let pid = rig.tools.processes().await.1.expect("recording");
    let recorded = std::fs::read_to_string(rig.run_dir.join("recorder.pid")).expect("recorder.pid");
    assert!(recorded.starts_with(&format!("{pid} ")), "{recorded}");
    let again = rig.err("record.start", json!({})).await;
    assert!(again.message.contains("already running"), "{}", again.message);
    tokio::time::sleep(Duration::from_secs(3)).await;
    let recorded = started.elapsed();
    let stopped = rig
        .ok("record.stop", json!({ "title": "The page counting" }))
        .await;
    // The recorder ran for at least `recorded` (start answered to stop asked)
    // and at most `whole` (start asked to stop answered). On a slow machine
    // the two calls themselves take a second or more.
    let whole = asked.elapsed();
    let id: Uuid = serde_json::from_value(stopped["artifact_id"].clone()).expect("artifact id");

    let (bytes, begun) = {
        let a = rig.stand_in.lock();
        assert_eq!(a.puts, 1);
        assert_eq!(a.commits, vec![id]);
        (a.uploaded[&id].clone(), a.begun[&id].clone())
    };
    assert_eq!(begun.kind, ArtifactKind::Video);
    assert_eq!(begun.mime, "video/mp4");
    assert_eq!(begun.title, "The page counting");
    assert_eq!(begun.bytes, bytes.len() as u64);
    let boxes = mp4_boxes(&bytes);
    let moov = boxes.iter().position(|b| b == "moov").expect("moov");
    let mdat = boxes.iter().position(|b| b == "mdat").expect("mdat");
    assert!(moov < mdat, "not +faststart: {boxes:?}");

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("video.mp4");
    std::fs::write(&file, &bytes).unwrap();
    let probe = ffprobe(&file).await;
    let stream = &probe["streams"][0];
    assert_eq!(stream["codec_name"], "h264");
    assert_eq!(stream["pix_fmt"], "yuv420p");
    assert!(probe["format"]["format_name"].as_str().unwrap().contains("mp4"));
    let duration: f64 = probe["format"]["duration"].as_str().unwrap().parse().unwrap();
    assert!(
        duration > recorded.as_secs_f64() - 1.0 && duration < whole.as_secs_f64() + 1.0,
        "the video is {duration} s long; the recorder ran between {} s and {} s",
        recorded.as_secs_f64(),
        whole.as_secs_f64()
    );
    let reported = begun.duration_ms.expect("duration_ms") as f64 / 1000.0;
    assert!(
        (reported - duration).abs() < 0.5,
        "reported {reported} s, the file is {duration} s"
    );
    // The page changed while it was recorded.
    let early = rgb(&file, Some(0.3)).await;
    let late = rgb(&file, Some(duration - 0.4)).await;
    assert_eq!(early.len(), late.len());
    assert_ne!(early, late, "the first and last frames are the same");

    // Nothing is left behind.
    assert_eq!(rig.tools.processes().await.1, None);
    assert!(!rig.run_dir.join("recorder.pid").exists());
    assert_eq!(std::fs::read_dir(&rig.record_dir).unwrap().count(), 0);
    rig.tools.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_cap_publishes_and_a_discard_leaves_nothing() {
    let bin = need_programs!();
    let display = display(1280, 800).await;
    let rig = rig(bin, &display, None, Duration::from_secs(2)).await;

    // At the cap the recording stops and is published without a stop.
    rig.ok("record.start", json!({ "title": "Capped" })).await;
    let pid = i32::try_from(rig.tools.processes().await.1.expect("recording")).unwrap();
    eventually(
        "the capped recording to be published",
        Duration::from_secs(20),
        || rig.stand_in.lock().commits.len() == 1,
    )
    .await;
    assert!(!alive(pid));
    let stopped = rig.ok("record.stop", json!({})).await;
    assert!(
        stopped["text"].as_str().unwrap().contains("reached its cap"),
        "{stopped}"
    );
    let id: Uuid = serde_json::from_value(stopped["artifact_id"].clone()).unwrap();
    assert_eq!(rig.stand_in.lock().commits, vec![id]);
    assert_eq!(rig.stand_in.lock().begun[&id].title, "Capped");

    // An aborted run discards its recording: no process, file or upload.
    rig.ok("record.start", json!({})).await;
    let pid = i32::try_from(rig.tools.processes().await.1.expect("recording")).unwrap();
    assert!(alive(pid));
    rig.tools.run_ended().await;
    assert!(!alive(pid));
    assert_eq!(rig.tools.processes().await, (None, None));
    assert_eq!(std::fs::read_dir(&rig.record_dir).unwrap().count(), 0);
    let a = rig.stand_in.lock();
    assert_eq!((a.puts, a.commits.len(), a.begun.len()), (1, 1, 1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_size_cap_stops_a_recording_and_publishes_it() {
    let bin = need_programs!();
    let display = display(1280, 800).await;
    // Under the stand-in's 2 MB limit on a request's body.
    let cap: u64 = 1024 * 1024;
    let rig = rig_with(bin, &display, None, Duration::from_secs(60), cap, |c| c).await;
    let site = web_server().await;
    rig.ok("browser.open", json!({ "url": format!("http://{site}/noise") }))
        .await;
    let started = Instant::now();
    rig.ok("record.start", json!({ "title": "Large" })).await;
    eventually(
        "the recording to reach its size cap",
        Duration::from_secs(40),
        || rig.stand_in.lock().commits.len() == 1,
    )
    .await;
    // Long before the length cap.
    assert!(started.elapsed() < Duration::from_secs(45));
    let stopped = rig.ok("record.stop", json!({})).await;
    assert!(
        stopped["text"].as_str().unwrap().contains("reached its cap"),
        "{stopped}"
    );
    let id: Uuid = serde_json::from_value(stopped["artifact_id"].clone()).unwrap();
    let bytes = rig.stand_in.lock().uploaded[&id].clone();
    // `-fs` caps the media; the index comes after it.
    let size = bytes.len() as u64;
    assert!(size > cap / 2 && size <= cap + cap / 8, "{size} bytes");
    let boxes = mp4_boxes(&bytes);
    assert!(boxes.iter().any(|b| b == "moov"), "{boxes:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recording_needs_an_open_run_and_one_capped_after_it_is_discarded() {
    let bin = need_programs!();
    let display = display(1280, 800).await;
    let rig = rig(bin, &display, None, Duration::from_secs(2)).await;

    // Outside a run (a background process of the agent's) nothing starts.
    let open = rig.run.lock().unwrap().take();
    let e = rig.err("record.start", json!({})).await;
    assert_eq!(e.code.as_str(), "invalid_request");
    assert!(e.message.contains("no run is open"), "{}", e.message);
    assert_eq!(rig.tools.processes().await, (None, None));
    assert_eq!(std::fs::read_dir(&rig.record_dir).map_or(0, Iterator::count), 0);

    // A recording of the run that reaches its cap after the run ended (before
    // the run's end discarded it) is discarded, not published.
    *rig.run.lock().unwrap() = open;
    rig.ok("record.start", json!({})).await;
    let pid = i32::try_from(rig.tools.processes().await.1.expect("recording")).unwrap();
    *rig.run.lock().unwrap() = Some(Uuid::new_v4());
    eventually("the recorder to reach its cap", Duration::from_secs(20), || {
        !alive(pid)
    })
    .await;
    let e = rig.err("record.stop", json!({})).await;
    assert!(e.message.contains("after its run ended"), "{}", e.message);
    let a = rig.stand_in.lock();
    assert_eq!((a.begun.len(), a.puts, a.commits.len()), (0, 0, 0));
    drop(a);
    assert_eq!(std::fs::read_dir(&rig.record_dir).unwrap().count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shared_screenshot_is_published_as_the_image_the_agent_got() {
    use base64::Engine as _;
    let bin = need_programs!();
    let display = display(1280, 800).await;
    let rig = rig(bin, &display, None, crate::record::MAX_DURATION).await;
    let site = web_server().await;
    rig.ok("browser.open", json!({ "url": format!("http://{site}/") }))
        .await;

    // Not asked to share: nothing is published.
    rig.ok("screen.screenshot", json!({})).await;
    assert_eq!(rig.stand_in.lock().begun.len(), 0);

    for (method, title, want) in [
        ("screen.screenshot", json!("The sign-in page"), "The sign-in page"),
        ("browser.screenshot", json!(null), "Screenshot of the page"),
    ] {
        let shot = rig.ok(method, json!({ "share": true, "title": title })).await;
        let text = shot["text"].as_str().unwrap();
        assert!(text.contains("Shared with the user"), "{text}");
        let id = rig.stand_in.lock().commits.last().copied().expect("committed");
        assert!(text.contains(&id.to_string()), "{text}");
        let a = rig.stand_in.lock();
        let begun = &a.begun[&id];
        assert_eq!(begun.kind, nanode_proto::ArtifactKind::Screenshot);
        assert_eq!((begun.title.as_str(), begun.mime.as_str()), (want, "image/png"));
        let sent = base64::engine::general_purpose::STANDARD
            .decode(shot["image"]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(a.uploaded[&id], sent, "{method}");
    }

    // Outside a run the image still comes back, with why it was not shared.
    let open = rig.run.lock().unwrap().take();
    let shot = rig.ok("screen.screenshot", json!({ "share": true })).await;
    assert!(shot["image"]["data"].is_string());
    let text = shot["text"].as_str().unwrap();
    assert!(
        text.contains("not shared") && text.contains("no run is open"),
        "{text}"
    );
    assert_eq!(rig.stand_in.lock().commits.len(), 2);
    *rig.run.lock().unwrap() = open;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_next_answer_of_the_run_says_once_that_a_recording_reached_its_cap() {
    let bin = need_programs!();
    let display = display(1280, 800).await;
    let rig = rig(bin, &display, None, Duration::from_secs(2)).await;
    rig.ok("record.start", json!({ "title": "Capped" })).await;
    // The stand-in counts a commit as it is asked; the daemon makes the
    // note once the answer is back, a moment later.
    let published = |n: usize| rig.stand_in.lock().commits.len() == n && rig.tools.inner.recorder.has_note();
    eventually(
        "the capped recording to be published",
        Duration::from_secs(20),
        || published(1),
    )
    .await;
    let id = rig.stand_in.lock().commits[0];
    // Any tool's answer, the first after the cap; then no other.
    let first = rig.text("screen.screenshot", json!({})).await;
    assert!(first.contains("reached its cap"), "{first}");
    assert!(first.contains(&id.to_string()), "{first}");
    let second = rig.text("screen.screenshot", json!({})).await;
    assert!(!second.contains("reached its cap"), "{second}");
    // `record.note`, which the extension asks after the tools the daemon
    // does not answer, has nothing more to say.
    assert_eq!(rig.text("record.note", json!({})).await, "");
    // `stop` still gives the artifact.
    let stopped = rig.ok("record.stop", json!({})).await;
    assert_eq!(stopped["artifact_id"], json!(id));

    rig.ok("record.start", json!({})).await;
    eventually("the second recording", Duration::from_secs(20), || published(2)).await;
    let note = rig.text("record.note", json!({})).await;
    assert!(note.contains("reached its cap"), "{note}");
    let e = rig.err("browser.snapshot", json!({})).await;
    assert!(!e.message.contains("reached its cap"), "{}", e.message);

    // A note not given by the end of its run is dropped with it.
    rig.tools.run_ended().await;
    rig.ok("record.start", json!({})).await;
    eventually("the third recording", Duration::from_secs(20), || published(3)).await;
    rig.tools.run_ended().await;
    assert_eq!(rig.text("record.note", json!({})).await, "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_publish_has_one_deadline_and_a_lost_commit_answer_may_have_published() {
    let bin = need_programs!();
    let display = display(1280, 800).await;
    let asked: Arc<Mutex<Vec<(String, Instant)>>> = Arc::default();
    let seen = asked.clone();
    let rig = rig_with(
        bin,
        &display,
        None,
        crate::record::MAX_DURATION,
        crate::record::MAX_BYTES,
        move |inner| {
            Arc::new(move |call: DaemonCall, deadline| {
                seen.lock().unwrap().push((call.tag().to_owned(), deadline));
                let commit = matches!(call, DaemonCall::ArtifactCommit(_));
                let answer = inner(call, deadline);
                if commit {
                    // Carried out, and its answer lost: the core drops the
                    // reply at the deadline, or as the daemon stops.
                    drop(answer);
                    oneshot::channel().1
                } else {
                    answer
                }
            })
        },
    )
    .await;
    rig.ok("record.start", json!({})).await;
    recording_begun(&rig).await;
    let stopping = Instant::now();
    let stopped = rig.ok("record.stop", json!({})).await;
    let text = stopped["text"].as_str().unwrap();
    assert!(text.contains("may have been published"), "{text}");
    let id: Uuid = serde_json::from_value(stopped["artifact_id"].clone()).expect("artifact id");
    assert!(text.contains(&id.to_string()), "{text}");
    assert_eq!(rig.stand_in.lock().commits, vec![id]);

    // Begin and commit share one deadline, well past a single request's
    // 60 s, so a publish outlasts a reconnect.
    let asked = asked.lock().unwrap().clone();
    let methods: Vec<&str> = asked.iter().map(|(m, _)| m.as_str()).collect();
    assert_eq!(methods, ["artifact.begin", "artifact.commit"]);
    assert_eq!(asked[0].1, asked[1].1);
    assert!(asked[0].1 >= stopping + crate::record::PUBLISH_WAIT);
    assert!(asked[0].1 <= Instant::now() + crate::record::PUBLISH_WAIT);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recording_file_that_is_not_an_mp4_is_not_published() {
    let bin = need_programs!();
    let display = display(1280, 800).await;
    let rig = rig(bin, &display, None, crate::record::MAX_DURATION).await;
    rig.ok("record.start", json!({})).await;
    // What any agent process can do: the file is the agent's. Its start
    // (the `ftyp` box, once written) is gone; `ffmpeg` writes on past the
    // hole.
    let file = recording_begun(&rig).await;
    std::fs::OpenOptions::new()
        .write(true)
        .open(&file)
        .unwrap()
        .set_len(0)
        .unwrap();
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let e = rig.err("record.stop", json!({})).await;
    assert_eq!(e.code.as_str(), "publish_failed");
    assert!(e.message.contains("not an MP4"), "{}", e.message);
    let a = rig.stand_in.lock();
    assert_eq!((a.begun.len(), a.puts, a.commits.len()), (0, 0, 0));
    drop(a);
    assert_eq!(std::fs::read_dir(&rig.record_dir).unwrap().count(), 0);
}
