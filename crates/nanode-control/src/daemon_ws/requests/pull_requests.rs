//! `pr.open`: a pull request made with the App's own access.

use nanode_proto::ErrorCode;
use nanode_proto::common::ArtifactKind;
use nanode_proto::daemon::{PrOpen, PrOpenResult};
use nanode_proto::events::PushDefaultBranchDetails;
use serde_json::Value;

use super::{Request, RequestError, RequestResult};
use crate::seams::{GitHubError, NewPullRequest, RepoName};
use crate::store::{LinkedArtifact, ThreadRow};

/// Whether `details` are `{repo, ref, old_sha, new_sha}` for a branch, with
/// both commits written as hex.
pub(super) fn push_details_valid(details: &serde_json::Map<String, Value>) -> bool {
    let Ok(d) = PushDefaultBranchDetails::from_details(details) else {
        return false;
    };
    let hex = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit());
    d.repo.contains('/') && d.git_ref.starts_with("refs/heads/") && hex(&d.old_sha) && hex(&d.new_sha)
}

/// What the agent is told of a pull request GitHub did not make.
fn refusal(e: &GitHubError) -> RequestError {
    let message = match e {
        GitHubError::Rejected { message } => format!("GitHub refused the pull request: {message}"),
        GitHubError::NotAccessible => "Nanode's GitHub App cannot reach the repository.".to_owned(),
        GitHubError::NotConfigured => "No GitHub App is configured.".to_owned(),
        GitHubError::Upstream { .. } => return super::github_failed(),
    };
    RequestError::refused(ErrorCode::GithubError, message)
}

impl Request {
    pub(super) async fn pr_open(&self, p: PrOpen) -> RequestResult {
        let thread = self.core.store.thread(self.thread_id).await?;
        let Some((owner, name)) = p.repo.split_once('/') else {
            return Err(RequestError::refused(
                ErrorCode::InvalidRequest,
                "repo must be owner/name.",
            ));
        };
        let repo = thread
            .as_ref()
            .and_then(ThreadRow::repo)
            .map(|r| RepoName::from(&r))
            .filter(|r| r.same_as(owner, name))
            .ok_or_else(|| {
                RequestError::refused(ErrorCode::RepoNotAttached, "The repository is not the thread's.")
            })?;
        // On every pull request, so a removed link or lost push access stops
        // working.
        self.may_use_repo(&repo).await?;
        let pr = NewPullRequest {
            head: p.head,
            base: p.base,
            title: p.title,
            body: p.body,
            draft: p.draft.unwrap_or(false),
        };
        let opened = self
            .core
            .github
            .open_pull_request(&repo, &pr)
            .await
            .map_err(|e| refusal(&e))?;
        let result = serde_json::to_value(PrOpenResult {
            url: opened.url.clone(),
            number: opened.number,
        })?;
        // The pull request goes on the head branch's watch.
        if let Ok(number) = i64::try_from(opened.number)
            && let Err(e) = self
                .core
                .store
                .record_pull_request(self.thread_id, &repo.full_name(), &pr.head, number)
                .await
        {
            tracing::warn!(thread_id = %self.thread_id, error = %e, "pr.open: recording the watch failed");
        }
        let artifact = LinkedArtifact {
            kind: ArtifactKind::PullRequest,
            title: pr.title,
            url: opened.url,
        };
        self.link(artifact, |_| result).await
    }
}
