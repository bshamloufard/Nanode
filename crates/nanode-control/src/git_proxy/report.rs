//! Which branches GitHub accepted from a push, read from its
//! `report-status` answer as the answer streams back to the client
//! (webhooks.md, Watches).
//!
//! ```text
//! report   = "unpack ok" LF *( "ok" SP refname LF / "ng" SP refname SP reason LF ) flush-pkt
//! ```
//!
//! With side-band, the report travels in band 1 of an outer run of
//! pkt-lines; band 2 (progress) is dropped as it is read and band 3 (a
//! fatal error) means nothing was accepted. Only an update GitHub answered
//! `ok`, after `unpack ok`, counts. The answer is passed on unchanged; the
//! reader keeps at most [`MAX_REPORT`] bytes and gives up past that.

use std::sync::{Arc, Mutex};

use bytes::Bytes;
use futures_util::StreamExt as _;
use uuid::Uuid;

use super::pktline::{Command, SideBand};
use crate::seams::{ProxyBackend, PushedBranch, RepoName};

/// The most bytes of report kept.
const MAX_REPORT: usize = 1 << 20;

/// Reads a `report-status` answer incrementally.
#[derive(Debug)]
pub(super) struct ReportReader {
    side_band: SideBand,
    /// Bytes of the outer stream not yet parsed (side-band only).
    outer: Vec<u8>,
    /// The report's own pkt-lines.
    inner: Vec<u8>,
    failed: bool,
}

fn pkt_len(prefix: &[u8]) -> Option<usize> {
    let s = std::str::from_utf8(prefix).ok()?;
    usize::from_str_radix(s, 16).ok()
}

impl ReportReader {
    pub(super) fn new(side_band: SideBand) -> Self {
        Self {
            side_band,
            outer: Vec::new(),
            inner: Vec::new(),
            failed: false,
        }
    }

    pub(super) fn feed(&mut self, data: &[u8]) {
        if self.failed {
            return;
        }
        if self.side_band == SideBand::None {
            self.inner.extend_from_slice(data);
        } else {
            self.outer.extend_from_slice(data);
            self.unwrap_bands();
        }
        if self.inner.len() > MAX_REPORT || self.outer.len() > MAX_REPORT {
            self.failed = true;
            self.inner = Vec::new();
            self.outer = Vec::new();
        }
    }

    /// Move whole band-1 packets of the outer stream to the report.
    fn unwrap_bands(&mut self) {
        let mut at = 0;
        while self.outer.len() >= at + 4 {
            let Some(len) = pkt_len(&self.outer[at..at + 4]) else {
                self.failed = true;
                return;
            };
            if len == 0 {
                at += 4;
                continue;
            }
            if len < 5 {
                self.failed = true;
                return;
            }
            if self.outer.len() < at + len {
                break;
            }
            let payload = &self.outer[at + 4..at + len];
            match payload[0] {
                1 => self.inner.extend_from_slice(&payload[1..]),
                2 => {}
                _ => {
                    self.failed = true;
                    return;
                }
            }
            at += len;
        }
        self.outer.drain(..at);
    }

    /// The refs GitHub answered `ok`, once the report is complete; `None`
    /// when it is incomplete, malformed, or the pack was not unpacked.
    pub(super) fn accepted(&self) -> Option<Vec<String>> {
        if self.failed {
            return None;
        }
        let mut at = 0;
        let mut lines = Vec::new();
        loop {
            let len = pkt_len(self.inner.get(at..at + 4)?)?;
            if len == 0 {
                break;
            }
            if len < 4 {
                return None;
            }
            let line = self.inner.get(at + 4..at + len)?;
            lines.push(std::str::from_utf8(line).ok()?.trim_end_matches('\n'));
            at += len;
        }
        let (first, rest) = lines.split_first()?;
        if *first != "unpack ok" {
            return None;
        }
        Some(
            rest.iter()
                .filter_map(|l| l.strip_prefix("ok "))
                .map(|r| r.split(' ').next().unwrap_or(r).to_owned())
                .collect(),
        )
    }
}

/// The branches `accepted` names among the push's commands, each with the
/// approval `approvals` gives its ref.
pub(super) fn pushed_branches(
    commands: &[Command],
    accepted: &[String],
    approvals: &[(String, Uuid)],
) -> Vec<PushedBranch> {
    commands
        .iter()
        .filter(|c| accepted.contains(&c.refname))
        .filter_map(|c| {
            let branch = c.refname.strip_prefix("refs/heads/")?;
            Some(PushedBranch {
                branch: branch.to_owned(),
                head_sha: (!c.new.bytes().all(|b| b == b'0')).then(|| c.new.clone()),
                old_sha: c.old.clone(),
                new_sha: c.new.clone(),
                approval_id: approvals.iter().find(|(r, _)| *r == c.refname).map(|(_, id)| *id),
            })
        })
        .collect()
}

/// A push passed on to GitHub, and where to record what it accepted.
pub(super) struct Pushed {
    /// The push's ref-update commands.
    pub commands: Vec<Command>,
    /// The approval each default-branch update used, by ref.
    pub approvals: Vec<(String, Uuid)>,
    pub backend: Arc<dyn ProxyBackend>,
    pub thread_id: Uuid,
    pub repo: RepoName,
}

/// What happens when the answer has been passed on (or dropped).
struct OnEnd {
    reader: Arc<Mutex<ReportReader>>,
    pushed: Pushed,
}

impl Drop for OnEnd {
    fn drop(&mut self) {
        let accepted = self
            .reader
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .accepted();
        let Some(accepted) = accepted else { return };
        // Taken here, in the order the answers ended, not when the spawned
        // task gets to run: two quick pushes' tasks may run either way.
        let answered_at = chrono::Utc::now();
        let p = &self.pushed;
        let branches = pushed_branches(&p.commands, &accepted, &p.approvals);
        if branches.is_empty() {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (backend, thread_id, repo) = (p.backend.clone(), p.thread_id, p.repo.clone());
        rt.spawn(async move {
            if backend
                .pushed(thread_id, &repo, &branches, answered_at)
                .await
                .is_err()
            {
                tracing::warn!(%thread_id, "git proxy: recording the pushed branches failed");
            }
        });
    }
}

/// Pass `response` on unchanged, reading GitHub's report on the way; when
/// the body ends, record the branches GitHub accepted (the thread's
/// watches and its `git.pushed` events).
pub(super) fn watch_answer(
    response: axum::response::Response,
    side_band: SideBand,
    pushed: Pushed,
) -> axum::response::Response {
    if !response.status().is_success() || pushed.commands.is_empty() {
        return response;
    }
    let (parts, body) = response.into_parts();
    let reader = Arc::new(Mutex::new(ReportReader::new(side_band)));
    let on_end = OnEnd {
        reader: reader.clone(),
        pushed,
    };
    let stream = body.into_data_stream().inspect(move |chunk| {
        // Held by the closure: dropped with the stream.
        let _ = &on_end;
        if let Ok(bytes) = chunk {
            let b: &Bytes = bytes;
            reader
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .feed(b);
        }
    });
    axum::response::Response::from_parts(parts, axum::body::Body::from_stream(stream))
}

#[cfg(test)]
mod tests {
    use super::super::pktline::pkt;
    use super::*;

    const A: &str = "1111111111111111111111111111111111111111";
    const Z: &str = "0000000000000000000000000000000000000000";

    fn report(lines: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        for l in lines {
            out.extend(pkt(format!("{l}\n").as_bytes()));
        }
        out.extend_from_slice(b"0000");
        out
    }

    fn banded(inner: &[u8], max: usize) -> Vec<u8> {
        let mut out = pkt(b"\x02Resolving deltas\n");
        for chunk in inner.chunks(max) {
            let mut b = vec![1u8];
            b.extend_from_slice(chunk);
            out.extend(pkt(&b));
        }
        out.extend(pkt(b"\x02done\n"));
        out.extend_from_slice(b"0000");
        out
    }

    #[test]
    fn reads_ok_refs_with_and_without_side_band_however_split() {
        let r = report(&[
            "unpack ok",
            "ok refs/heads/a",
            "ng refs/heads/b non-fast-forward",
            "ok refs/heads/c",
        ]);
        for (side_band, bytes) in [
            (SideBand::None, r.clone()),
            (SideBand::Small, banded(&r, 7)),
            (SideBand::Large, banded(&r, 1000)),
        ] {
            for split in [1, 3, 64, bytes.len()] {
                let mut reader = ReportReader::new(side_band);
                for chunk in bytes.chunks(split) {
                    reader.feed(chunk);
                }
                assert_eq!(
                    reader.accepted(),
                    Some(vec!["refs/heads/a".to_owned(), "refs/heads/c".to_owned()])
                );
            }
        }
    }

    #[test]
    fn nothing_counts_without_unpack_ok_or_a_whole_report() {
        let mut reader = ReportReader::new(SideBand::None);
        reader.feed(&report(&[
            "unpack index-pack failed",
            "ng refs/heads/a unpacker error",
        ]));
        assert_eq!(reader.accepted(), None);
        let whole = report(&["unpack ok", "ok refs/heads/a"]);
        let mut reader = ReportReader::new(SideBand::None);
        reader.feed(&whole[..whole.len() - 4]);
        assert_eq!(reader.accepted(), None);
        let mut reader = ReportReader::new(SideBand::Large);
        reader.feed(&pkt(b"\x03fatal: no\n"));
        reader.feed(&banded(&whole, 100));
        assert_eq!(reader.accepted(), None);
        let mut reader = ReportReader::new(SideBand::None);
        reader.feed(b"zzzz");
        assert_eq!(reader.accepted(), None);
    }

    #[test]
    fn a_deleted_branch_has_no_head() {
        let commands = vec![
            Command {
                old: Z.to_owned(),
                new: A.to_owned(),
                refname: "refs/heads/a".to_owned(),
            },
            Command {
                old: A.to_owned(),
                new: Z.to_owned(),
                refname: "refs/heads/gone".to_owned(),
            },
            Command {
                old: Z.to_owned(),
                new: A.to_owned(),
                refname: "refs/heads/refused".to_owned(),
            },
        ];
        let accepted = vec!["refs/heads/a".to_owned(), "refs/heads/gone".to_owned()];
        let approval = Uuid::new_v4();
        let approvals = vec![("refs/heads/gone".to_owned(), approval)];
        assert_eq!(
            pushed_branches(&commands, &accepted, &approvals),
            vec![
                PushedBranch {
                    branch: "a".to_owned(),
                    head_sha: Some(A.to_owned()),
                    old_sha: Z.to_owned(),
                    new_sha: A.to_owned(),
                    approval_id: None,
                },
                PushedBranch {
                    branch: "gone".to_owned(),
                    head_sha: None,
                    old_sha: A.to_owned(),
                    new_sha: Z.to_owned(),
                    approval_id: Some(approval),
                },
            ]
        );
    }
}
