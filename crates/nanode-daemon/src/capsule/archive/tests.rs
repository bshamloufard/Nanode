//! What is packed and what is refused.

use std::os::unix::fs::{MetadataExt, PermissionsExt};

use nanode_proto::capsule::OmittedReason;

use super::super::omitted;
use super::pack::pack;
use super::*;

fn caps(root: &Path, select: Select) -> PackRequest {
    PackRequest {
        root: root.to_path_buf(),
        select,
        file_cap: 100,
        total_cap: 250,
        prefix: "web/".into(),
    }
}

fn files_of(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    fn go(root: &Path, rel: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(root.join(rel)).expect("dir").flatten() {
            let p = rel.join(e.file_name());
            let meta = std::fs::symlink_metadata(root.join(&p)).expect("meta");
            if meta.is_dir() {
                go(root, &p, out);
            } else {
                out.push(p.to_string_lossy().into_owned());
            }
        }
    }
    go(dir, Path::new(""), &mut out);
    out.sort();
    out
}

#[test]
fn the_deny_list_matches_by_name() {
    for name in [
        ".env",
        ".env.local",
        "server.pem",
        "tls.key",
        "id_ed25519",
        ".netrc",
        ".git-credentials",
    ] {
        assert!(is_secret_name(name), "{name}");
    }
    for name in ["env", "keys.txt", "my_id", "README.md", "a.pem.txt"] {
        assert!(!is_secret_name(name), "{name}");
    }
}

#[test]
fn a_pack_keeps_to_the_caps_and_round_trips_modes_and_links() {
    let src = tempfile::tempdir().expect("tmp");
    let root = src.path();
    std::fs::create_dir_all(root.join("a/b")).expect("dirs");
    std::fs::write(root.join("a/b/small.txt"), "small").expect("write");
    std::fs::write(root.join("run.sh"), "#!/bin/sh\n").expect("write");
    std::fs::set_permissions(root.join("run.sh"), std::fs::Permissions::from_mode(0o755)).expect("mode");
    std::fs::write(root.join("big.bin"), vec![1u8; 101]).expect("write");
    std::fs::write(root.join("m1"), vec![2u8; 90]).expect("write");
    std::fs::write(root.join("m2"), vec![3u8; 90]).expect("write");
    std::fs::write(root.join("m3"), vec![4u8; 90]).expect("write");
    std::fs::write(root.join(".env"), "SECRET=1").expect("write");
    std::os::unix::fs::symlink("a/b/small.txt", root.join("link")).expect("symlink");
    let paths: Vec<String> = [
        "a/b/small.txt",
        "run.sh",
        "big.bin",
        "m1",
        "m2",
        "m3",
        ".env",
        "link",
        "gone",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    let mut out = Vec::new();
    let report = pack(&caps(root, Select::Listed), &path_list(&paths)[..], &mut out).expect("pack");
    let reasons: Vec<(String, OmittedReason)> = report
        .omitted
        .iter()
        .map(|o| (o.path.clone(), o.reason.clone()))
        .collect();
    assert!(
        reasons.contains(&("web/.env".into(), OmittedReason::SecretFile)),
        "{reasons:?}"
    );
    assert!(
        reasons.contains(&("web/big.bin".into(), OmittedReason::OverFileCap)),
        "{reasons:?}"
    );
    // Sorted: small.txt (5), link, m1 (90), m2 (90) fit in 250; m3 does not; run.sh (10) does.
    assert!(
        reasons.contains(&("web/m3".into(), OmittedReason::OverTotalCap)),
        "{reasons:?}"
    );
    assert_eq!(report.files, 5);
    // The same files give the same bytes.
    let mut again = Vec::new();
    pack(&caps(root, Select::Listed), &path_list(&paths)[..], &mut again).expect("pack");
    assert_eq!(out, again);

    let dst = tempfile::tempdir().expect("tmp");
    let unpacked = unpack(
        &UnpackRequest {
            root: dst.path().to_path_buf(),
            refuse: vec![],
        },
        &out[..],
    )
    .expect("unpack");
    assert_eq!(unpacked.files, 5, "{unpacked:?}");
    assert!(unpacked.refused.is_empty());
    assert_eq!(
        files_of(dst.path()),
        ["a/b/small.txt", "link", "m1", "m2", "run.sh"]
    );
    let mode = std::fs::metadata(dst.path().join("run.sh")).expect("meta").mode() & 0o777;
    assert_eq!(mode, 0o755);
    assert_eq!(
        std::fs::read_link(dst.path().join("link")).expect("link"),
        Path::new("a/b/small.txt")
    );
    assert_eq!(
        std::fs::metadata(dst.path().join("m1")).expect("meta").mtime(),
        std::fs::metadata(root.join("m1")).expect("meta").mtime()
    );
}

#[test]
fn a_walk_skips_repositories_caches_and_the_daemons_directory() {
    let src = tempfile::tempdir().expect("tmp");
    let root = src.path();
    for dir in ["web/.git", "node_modules/x", "home/run", "notes/deep"] {
        std::fs::create_dir_all(root.join(dir)).expect("dirs");
    }
    std::fs::write(root.join("web/a.txt"), "repo file").expect("write");
    std::fs::write(root.join("node_modules/x/i.js"), "cache").expect("write");
    std::fs::write(root.join("home/run/session_token"), "token").expect("write");
    std::fs::write(root.join("notes/deep/plan.md"), "plan").expect("write");
    std::fs::write(root.join("top.txt"), "top").expect("write");
    let request = PackRequest {
        root: root.to_path_buf(),
        select: Select::Walk {
            skip: vec!["web".into()],
            skip_abs: vec![root.join("home")],
        },
        file_cap: 1000,
        total_cap: 1000,
        prefix: String::new(),
    };
    let mut out = Vec::new();
    let report = pack(&request, io::empty(), &mut out).expect("pack");
    assert_eq!(report.files, 2);
    assert_eq!(
        report.omitted,
        vec![omitted("node_modules".into(), OmittedReason::Cache, None, None)]
    );
    let dst = tempfile::tempdir().expect("tmp");
    unpack(
        &UnpackRequest {
            root: dst.path().to_path_buf(),
            refuse: vec![],
        },
        &out[..],
    )
    .expect("unpack");
    assert_eq!(files_of(dst.path()), ["notes/deep/plan.md", "top.txt"]);
}

/// A tar.zst built by hand, entry by entry, with no checks.
fn hostile(entries: &[(&str, tar::EntryType, &[u8], Option<&str>)]) -> Vec<u8> {
    let mut tar_bytes = Vec::new();
    for (path, kind, data, link) in entries {
        let mut header = tar::Header::new_old();
        {
            let raw = header.as_old_mut();
            raw.name[..path.len()].copy_from_slice(path.as_bytes());
            if let Some(link) = link {
                raw.linkname[..link.len()].copy_from_slice(link.as_bytes());
            }
        }
        header.set_entry_type(*kind);
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar_bytes.extend_from_slice(header.as_bytes());
        tar_bytes.extend_from_slice(data);
        let pad = (512 - data.len() % 512) % 512;
        tar_bytes.extend(std::iter::repeat_n(0u8, pad));
    }
    tar_bytes.extend([0u8; 1024]);
    zstd::stream::encode_all(&tar_bytes[..], 3).expect("zstd")
}

#[test]
fn hostile_entries_are_refused_and_nothing_lands_outside() {
    let base = tempfile::tempdir().expect("tmp");
    let root = base.path().join("ws");
    let outside = base.path().join("outside");
    std::fs::create_dir_all(&root).expect("dir");
    std::fs::create_dir_all(&outside).expect("dir");
    // A link the agent left on disk, pointing out of the workspace.
    std::os::unix::fs::symlink(&outside, root.join("planted")).expect("symlink");
    let abs = format!("{}/abs.txt", outside.display());
    let archive = hostile(&[
        (abs.as_str(), tar::EntryType::Regular, b"x", None),
        ("../escape.txt", tar::EntryType::Regular, b"x", None),
        ("a/../../escape2.txt", tar::EntryType::Regular, b"x", None),
        (
            "evil",
            tar::EntryType::Symlink,
            b"",
            Some(outside.to_str().expect("utf-8")),
        ),
        ("evil/through.txt", tar::EntryType::Regular, b"x", None),
        ("planted/through-disk.txt", tar::EntryType::Regular, b"x", None),
        ("dev", tar::EntryType::Char, b"", None),
        ("blk", tar::EntryType::Block, b"", None),
        ("fifo", tar::EntryType::Fifo, b"", None),
        ("hard", tar::EntryType::Link, b"", Some("/etc/passwd")),
        (
            ".git/hooks/post-checkout",
            tar::EntryType::Regular,
            b"#!/bin/sh\n",
            None,
        ),
        ("web/x.txt", tar::EntryType::Regular, b"x", None),
        ("ok/fine.txt", tar::EntryType::Regular, b"fine", None),
        // A file entry over a symbolic link replaces the link.
        ("planted", tar::EntryType::Regular, b"replaced", None),
    ]);
    let report = unpack(
        &UnpackRequest {
            root: root.clone(),
            refuse: vec!["web".into()],
        },
        &archive[..],
    )
    .expect("unpack");
    assert!(files_of(&outside).is_empty(), "{:?}", files_of(&outside));
    assert!(!base.path().join("escape.txt").exists());
    assert!(!base.path().join("escape2.txt").exists());
    let refused = report.refused.join("\n");
    for (path, why) in [
        (abs.as_str(), "an absolute path"),
        ("../escape.txt", "a .. component"),
        ("a/../../escape2.txt", "a .. component"),
        ("evil/through.txt", "a symbolic link is on its path"),
        ("planted/through-disk.txt", "a symbolic link is on its path"),
        ("dev", "a device"),
        ("blk", "a device"),
        ("fifo", "a FIFO"),
        ("hard", "a hard link"),
        (".git/hooks/post-checkout", "inside a .git directory"),
        ("web/x.txt", "inside a repository"),
    ] {
        assert!(
            refused.contains(&format!("refused {path}: {why}")),
            "{path}: {refused}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(root.join("ok/fine.txt")).expect("read"),
        "fine"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("planted")).expect("read"),
        "replaced"
    );
    assert!(
        std::fs::symlink_metadata(root.join("evil"))
            .expect("meta")
            .file_type()
            .is_symlink()
    );
}

#[test]
fn a_truncated_archive_is_an_error() {
    let src = tempfile::tempdir().expect("tmp");
    std::fs::write(src.path().join("f"), vec![7u8; 5000]).expect("write");
    let mut out = Vec::new();
    pack(
        &PackRequest {
            root: src.path().to_path_buf(),
            select: Select::Listed,
            file_cap: 10_000,
            total_cap: 10_000,
            prefix: String::new(),
        },
        &path_list(&["f".into()])[..],
        &mut out,
    )
    .expect("pack");
    let dst = tempfile::tempdir().expect("tmp");
    let cut = &out[..out.len() / 2];
    assert!(
        unpack(
            &UnpackRequest {
                root: dst.path().to_path_buf(),
                refuse: vec![],
            },
            cut
        )
        .is_err()
    );
}
