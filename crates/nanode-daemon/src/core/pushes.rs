//! `bash.check`: whether a shell command pushes what the git proxy would
//! refuse, a tag, or the default branch without an approval for exactly that
//! update (events.md, approval details).

use nanode_proto::codes;
use nanode_proto::events::PushDefaultBranchDetails;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{Core, Internal};
use crate::gitsetup::{self, GitContext};
use crate::socket::LocalReply;

/// An approved `push_default_branch`: lets one push of `ref` from `old_sha`
/// to `new_sha` through (events.md, approval details).
pub(super) type PushApproval = PushDefaultBranchDetails;

/// The details of an approved push, with the commits in lower case; `None`
/// unless all four are strings.
pub(super) fn push_approval(details: &serde_json::Map<String, Value>) -> Option<PushApproval> {
    let mut approval = PushDefaultBranchDetails::from_details(details).ok()?;
    approval.old_sha.make_ascii_lowercase();
    approval.new_sha.make_ascii_lowercase();
    Some(approval)
}

/// Whether `approval` lets this one update through.
fn push_allowed(approval: &PushApproval, repo: &str, git_ref: &str, old_sha: &str, new_sha: &str) -> bool {
    approval.repo.eq_ignore_ascii_case(repo)
        && approval.git_ref == git_ref
        && approval.old_sha == old_sha
        && approval.new_sha == new_sha
}

/// `old_sha` of a branch that does not exist.
const ZERO_SHA: &str = "0000000000000000000000000000000000000000";

impl Core {
    /// The extension's `tool_call` hook: does this shell command push a tag
    /// (which the git proxy refuses), or push to the default branch without
    /// an approved `push_default_branch` approval for exactly that update?
    /// An approval that lets a push through here is used up.
    pub(super) fn check_bash(&mut self, params: Value, reply: oneshot::Sender<LocalReply>) {
        let command = params["command"].as_str().unwrap_or("").to_owned();
        let targets = gitsetup::push_targets(&command);
        let (Some(repo), Some(dir)) = (self.config.as_ref().and_then(|c| c.repo.clone()), self.repo_dir())
        else {
            let _ = reply.send(Ok(json!({"block": false})));
            return;
        };
        if targets.is_empty() {
            let _ = reply.send(Ok(json!({"block": false})));
            return;
        }
        let approved = self.approved_pushes.clone();
        let git = self.git_context();
        let internal = self.internal_tx.clone();
        tokio::spawn(async move {
            let answer = check_pushes(&git, &dir, &repo, targets, approved).await;
            let reply_value = match answer {
                Ok(used) => {
                    if !used.is_empty() {
                        let _ = internal.send(Internal::PushApprovalsUsed(used));
                    }
                    json!({"block": false})
                }
                Err(reason) => json!({"block": true, "reason": reason}),
            };
            let _ = reply.send(Ok(reply_value));
        });
    }
}

/// The branch `origin/HEAD` names (the remote's default branch, recorded
/// by the clone).
pub(super) async fn default_branch(git: &GitContext, dir: &std::path::Path) -> Option<String> {
    let full = git
        .output(dir, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
        .await
        .ok()?;
    full.strip_prefix("origin/").map(str::to_owned)
}

/// The code the git proxy refuses a push of anything but a branch with.
const REF_NOT_ALLOWED: &str = "ref_not_allowed";

/// `bash.check` for the pushes of one command: `Ok` with the approvals
/// they use up, or `Err` with the reason to give the agent.
async fn check_pushes(
    git: &GitContext,
    dir: &std::path::Path,
    repo: &nanode_proto::RepoRef,
    targets: Vec<gitsetup::PushTarget>,
    mut approved: Vec<PushApproval>,
) -> Result<Vec<PushApproval>, String> {
    let not_a_branch = |what: &str| {
        format!(
            "{REF_NOT_ALLOWED}: only branches can be pushed; the git proxy refuses {what}. Push your \
             work to a branch."
        )
    };
    let default = default_branch(git, dir)
        .await
        .or_else(|| repo.base_branch.clone())
        .unwrap_or_else(|| "main".to_owned());
    let current = git.output(dir, &["symbolic-ref", "--short", "HEAD"]).await.ok();
    let mut used = Vec::new();
    for target in targets {
        if target.dst.as_deref() == Some(gitsetup::TAGS) {
            return Err(not_a_branch("tags"));
        }
        if let Some(dst) = target.dst.as_deref().filter(|d| d.starts_with("refs/")) {
            return Err(not_a_branch(dst));
        }
        if let Some(src) = target.src.as_deref().filter(|s| !s.starts_with('@'))
            && git
                .output(
                    dir,
                    &["rev-parse", "--verify", "--quiet", &format!("refs/tags/{src}")],
                )
                .await
                .is_ok()
            && git
                .output(
                    dir,
                    &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{src}")],
                )
                .await
                .is_err()
        {
            return Err(not_a_branch(&format!("the tag {src}")));
        }
        let dst = if target.dst.as_deref() == Some("@all") {
            Some(default.clone())
        } else {
            target.dst.clone().or_else(|| current.clone())
        };
        if dst.as_deref() != Some(default.as_str()) {
            continue;
        }
        let src = match target.src.as_deref() {
            None | Some("@all") => "HEAD".to_owned(),
            Some(src) => src.to_owned(),
        };
        let git_ref = format!("refs/heads/{default}");
        let new_sha = git
            .output(dir, &["rev-parse", "--verify", &format!("{src}^{{commit}}")])
            .await
            .ok()
            .map(|s| s.to_ascii_lowercase());
        // Where the branch is on the remote now, as the push will state it.
        let old_sha = git
            .output(dir, &["ls-remote", "origin", &git_ref])
            .await
            .ok()
            .map(|out| {
                out.split_whitespace()
                    .next()
                    .map_or_else(|| ZERO_SHA.to_owned(), str::to_ascii_lowercase)
            });
        let full_name = repo.full_name();
        let found = match (&old_sha, &new_sha) {
            (Some(old), Some(new)) => approved
                .iter()
                .position(|a| push_allowed(a, &full_name, &git_ref, old, new)),
            _ => None,
        };
        let Some(i) = found else {
            let details = json!({
                "repo": full_name,
                "ref": git_ref,
                "old_sha": old_sha.unwrap_or_else(|| format!("<the commit {git_ref} is at on the remote now>")),
                "new_sha": new_sha.unwrap_or_else(|| "<the commit you push>".to_owned()),
            });
            return Err(format!(
                "{}: pushing to {default} needs approval (push_default_branch). Push a branch of your \
                 own and call open_pull_request, or call request_approval with kind \
                 \"push_default_branch\" and details {details} first. old_sha is the commit {git_ref} \
                 is at on the remote now (git ls-remote origin {git_ref}; forty zeros if it does not \
                 exist) and new_sha the commit you push. An approval lets exactly one push through.",
                codes::APPROVAL_REQUIRED
            ));
        };
        used.push(approved.remove(i));
    }
    Ok(used)
}
