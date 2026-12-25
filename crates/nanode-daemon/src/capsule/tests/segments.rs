//! The session log in segments (decision 0038): a turn stores its end, a
//! restore joins it, and nothing learnt later stays in what was stored.

use nanode_proto::capsule::BlobPart;

use super::*;

/// The segment length of these tests.
const SEGMENT: usize = 1000;

/// A world whose session log is stored in segments.
fn segmented() -> World {
    let mut world = World::new();
    world.ctx.session_segment = NonZeroUsize::new(SEGMENT);
    world
}

fn session_file(world: &World) -> PathBuf {
    world.ctx.sessions_dir.join(format!("2026-12-03_{THREAD}.jsonl"))
}

/// A session header, as Pi writes it for a thread that runs in `world`, and
/// `lines` messages of 50 bytes or so.
fn log(world: &World, lines: usize) -> String {
    let cwd = serde_json::to_string(&world.ws()).expect("json");
    let mut log = format!("{{\"cwd\":{cwd},\"id\":\"{THREAD}\",\"type\":\"session\",\"version\":3}}\n");
    for n in 0..lines {
        log.push_str(&format!(
            "{{\"type\":\"message\",\"n\":{n:04},\"text\":\"a few words\"}}\n"
        ));
    }
    log
}

fn save(world: &World, log: &str) {
    std::fs::write(session_file(world), log).expect("write");
}

/// What a blob of the session holds, as stored.
fn text_of(cloud: &Cloud, part: &BlobPart) -> String {
    let dir = tempfile::tempdir().expect("tmp");
    let file = dir.path().join("blob");
    let blob = cloud.store.lock().expect("lock").blobs[part.blob.digest().as_str()].clone();
    std::fs::write(&file, blob).expect("write");
    let (name, bytes) = session::session_from(&file).expect("session");
    assert_eq!(name, format!("2026-12-03_{THREAD}.jsonl"));
    String::from_utf8(bytes).expect("utf-8")
}

fn kept_files(world: &World) -> BTreeSet<String> {
    let dir = std::fs::read_dir(world.ctx.keep_dir()).expect("keep");
    dir.flatten()
        .map(|file| file.file_name().to_string_lossy().into_owned())
        .collect()
}

fn digests(parts: &[BlobPart]) -> BTreeSet<String> {
    parts
        .iter()
        .map(|part| part.blob.digest().as_str().to_owned())
        .collect()
}

#[tokio::test]
async fn a_turn_uploads_the_end_of_the_log_and_a_restore_joins_it() {
    let cloud = Cloud::start().await;
    let world = segmented();
    save(&world, &log(&world, 100));
    let (written, last) = world.write(Last::default(), &cloud).await;
    assert!(written.is_ok(), "{written:?}");
    let first = cloud.last_manifest();
    assert_eq!(first.schema, 2);
    assert!(first.harness.session_sealed.len() >= 4, "{:?}", first.harness);
    let stored: String = first
        .harness
        .segments()
        .map(|part| text_of(&cloud, part))
        .collect();
    assert_eq!(stored, log(&world, 100));
    assert_eq!(kept_files(&world), digests(&first.harness.session_sealed));

    // A turn adds two lines: one blob goes up, the open segment.
    save(&world, &log(&world, 102));
    let (written, last) = world.write(last, &cloud).await;
    assert_eq!(written, Ok(Written::Committed { n: 2, uploaded: 1 }));
    let second = cloud.last_manifest();
    assert_eq!(second.harness.session_sealed, first.harness.session_sealed);

    // A long turn seals more of the log, and leaves what was sealed.
    save(&world, &log(&world, 160));
    let (written, last) = world.write(last, &cloud).await;
    assert!(written.is_ok(), "{written:?}");
    let third = cloud.last_manifest().harness.session_sealed;
    let before = &first.harness.session_sealed;
    assert!(third.len() > before.len());
    assert_eq!(third[..before.len()], before[..]);
    assert_eq!(kept_files(&world), digests(&third));
    let (again, _) = world.write(last, &cloud).await;
    assert_eq!(again, Ok(Written::Skipped { n: Some(3) }));

    // The new machine has the whole log, and has nothing sealed to upload.
    let there = segmented();
    there.restore_from(&cloud).await.expect("restore");
    let restored = std::fs::read_to_string(session_file(&there)).expect("session");
    assert_eq!(restored, log(&there, 160));
}

#[tokio::test]
async fn a_value_learnt_late_is_taken_out_of_the_segment_that_has_it() {
    let cloud = Cloud::start().await;
    let world = segmented();
    let secret = "nanode-dummy-learnt-late";
    // In an early segment, long sealed when the value becomes known.
    let raw = log(&world, 100).replacen(
        "\"n\":0030,\"text\":\"a few words",
        &format!("\"n\":0030,\"text\":\"{secret}"),
        1,
    );
    assert!(raw.contains(secret));
    save(&world, &raw);
    let (written, last) = world.write(Last::default(), &cloud).await;
    assert!(written.is_ok(), "{written:?}");
    let before = cloud.last_manifest().harness;
    let holds = |part: &BlobPart| text_of(&cloud, part).contains(secret);
    let at = before
        .session_sealed
        .iter()
        .position(holds)
        .expect("sealed with the value in it");

    world.ctx.redactor.add_secrets([("LATE", secret)]);
    let (written, _) = world.write(last, &cloud).await;
    // That segment alone is stored again: the cuts did not move.
    assert_eq!(written, Ok(Written::Committed { n: 2, uploaded: 1 }));
    let after = cloud.last_manifest().harness;
    assert_eq!(after.session, before.session);
    for (i, (old, new)) in before
        .session_sealed
        .iter()
        .zip(&after.session_sealed)
        .enumerate()
    {
        assert_eq!(old != new, i == at, "segment {i}");
    }
    assert_eq!(after.session_sealed.len(), before.session_sealed.len());
    // Nothing the capsule names has the value, nor does the machine keep it.
    assert!(!after.segments().any(holds));
    assert!(text_of(&cloud, &after.session_sealed[at]).contains("[redacted:LATE]"));
    assert_eq!(kept_files(&world), digests(&after.session_sealed));

    let there = segmented();
    there.restore_from(&cloud).await.expect("restore");
    let restored = std::fs::read_to_string(session_file(&there)).expect("session");
    assert_eq!(
        restored,
        log(&there, 100).replacen(
            "\"n\":0030,\"text\":\"a few words",
            "\"n\":0030,\"text\":\"[redacted:LATE]",
            1
        )
    );
}

#[tokio::test]
async fn a_log_the_harness_rewrote_is_stored_as_it_is_now() {
    let cloud = Cloud::start().await;
    let world = segmented();
    save(&world, &log(&world, 100));
    let (_, last) = world.write(Last::default(), &cloud).await;
    let first = cloud.last_manifest().harness.session_sealed;

    // A line in the middle goes, as Claude Code drops one it takes back.
    let rewritten = log(&world, 100).replacen(
        "{\"type\":\"message\",\"n\":0050,\"text\":\"a few words\"}\n",
        "",
        1,
    );
    assert_ne!(rewritten, log(&world, 100));
    save(&world, &rewritten);
    let (written, _) = world.write(last, &cloud).await;
    assert!(written.is_ok(), "{written:?}");
    let now = cloud.last_manifest().harness;
    let stored: String = now.segments().map(|part| text_of(&cloud, part)).collect();
    assert_eq!(stored, rewritten);
    assert_eq!(now.session_sealed[0], first[0], "what lies before it is reused");
}

#[tokio::test]
async fn a_repair_makes_a_damaged_or_lost_segment_again() {
    let cloud = Cloud::start().await;
    let world = segmented();
    save(&world, &log(&world, 100));
    let (_, last) = world.write(Last::default(), &cloud).await;
    let first = cloud.last_manifest().harness;
    let names: Vec<&str> = first
        .session_sealed
        .iter()
        .map(|part| part.blob.digest().as_str())
        .collect();
    // Storage lost two; of one the kept copy is damaged, of one it is gone.
    {
        let mut store = cloud.store.lock().expect("lock");
        store.blobs.remove(names[0]);
        store.blobs.remove(names[1]);
    }
    std::fs::write(world.ctx.keep_dir().join(names[0]), "not a segment").expect("write");
    std::fs::remove_file(world.ctx.keep_dir().join(names[1])).expect("remove");

    let (repaired, _) = world.write_as(last, &cloud, true).await;
    assert_eq!(repaired, Ok(Written::Committed { n: 2, uploaded: 2 }));
    assert_eq!(cloud.last_manifest().harness, first);
    let there = segmented();
    there
        .restore_from(&cloud)
        .await
        .expect("the repaired capsule restores");
    let restored = std::fs::read_to_string(session_file(&there)).expect("session");
    assert_eq!(restored, log(&there, 100));
}

/// A control plane that sends no segment length does not know segments: the
/// capsule is the one written before there were any. Such a capsule restores
/// into a machine that has them, and the next one is in segments.
#[tokio::test]
async fn an_old_capsule_restores_and_the_next_one_is_in_segments() {
    let cloud = Cloud::start().await;
    let mut world = segmented();
    world.ctx.session_segment = None;
    save(&world, &log(&world, 100));
    let (written, _) = world.write(Last::default(), &cloud).await;
    assert!(written.is_ok(), "{written:?}");
    let old = cloud.last_manifest();
    let json = serde_json::to_value(&old).expect("json");
    assert_eq!(json["schema"], 1);
    assert!(json["harness"].get("session_sealed").is_none(), "{json}");
    assert_eq!(text_of(&cloud, &old.harness.session), log(&world, 100));

    let there = segmented();
    there.restore_from(&cloud).await.expect("restore");
    let restored = std::fs::read_to_string(session_file(&there)).expect("session");
    assert_eq!(restored, log(&there, 100));

    // An older daemon's `last.json` names no segments.
    let last: Last =
        serde_json::from_value(json!({"n": 1, "fingerprint": null, "bundles": []})).expect("last");
    let (written, _) = there.write(last, &cloud).await;
    assert!(written.is_ok(), "{written:?}");
    let new = cloud.last_manifest();
    assert_eq!(new.schema, 2);
    let stored: String = new.harness.segments().map(|part| text_of(&cloud, part)).collect();
    assert_eq!(stored, log(&there, 100));
}

/// A control plane from before segments reads the stored manifest, drops the
/// field it does not know and sends the rest.
#[tokio::test]
async fn the_end_of_a_log_is_never_restored_as_the_whole() {
    let cloud = Cloud::start().await;
    let world = segmented();
    save(&world, &log(&world, 100));
    let (written, _) = world.write(Last::default(), &cloud).await;
    assert!(written.is_ok(), "{written:?}");
    let mut manifests = cloud.manifests.lock().expect("lock").clone();
    manifests[0].harness.session_sealed.clear();
    *cloud.manifests.lock().expect("lock") = manifests;

    let there = segmented();
    let e = there.restore_from(&cloud).await.expect_err("refused");
    assert!(e.contains("segments"), "{e}");
    assert!(!session_file(&there).exists());
}

#[tokio::test]
async fn a_log_of_one_segment_gives_the_manifest_it_always_gave() {
    let cloud = Cloud::start().await;
    let mut world = segmented();
    save(&world, &log(&world, 5));
    let (written, last) = world.write(Last::default(), &cloud).await;
    assert!(written.is_ok(), "{written:?}");
    let manifest = cloud.last_manifest();
    assert_eq!(manifest.schema, 1);
    assert_eq!(manifest.harness.session_sealed, []);
    // Nothing differs from what is written without segments.
    world.ctx.session_segment = None;
    let (written, _) = world.write(last, &cloud).await;
    assert_eq!(written, Ok(Written::Skipped { n: Some(1) }));
}

#[test]
fn only_a_length_the_control_plane_sent_makes_segments() {
    let limits = |value: serde_json::Value| {
        let limits = json!({"capsule_session_segment": value});
        session_segment(limits.as_object().expect("an object"))
    };
    assert_eq!(limits(json!(4096)), NonZeroUsize::new(4096));
    assert_eq!(limits(json!(0)), None);
    assert_eq!(limits(json!("4096")), None);
    assert_eq!(session_segment(&serde_json::Map::new()), None);
}
