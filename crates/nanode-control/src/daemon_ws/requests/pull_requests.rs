//! `pr.open`: a pull request made with the App's own access.

use nanode_proto::ErrorCode;
use nanode_proto::common::ArtifactKind;
use nanode_proto::daemon::PrOpenResult;
use nanode_proto::events::PushDefaultBranchDetails;
use serde_json::Value;

use super::RequestCtx;
use crate::seams::{GitHubError, NewPullRequest, RepoName};
use crate::store::{LinkedArtifact, StoreError, StoreResult, StoredResponse, ThreadRow};

/// Whether `details` are `{repo, ref, old_sha, new_sha}` for a branch, with
/// both commits written as hex.
pub(super) fn push_details_valid(details: &serde_json::Map<String, Value>) -> bool {
    let Ok(d) = PushDefaultBranchDetails::from_details(details) else {
        return false;
    };
    let hex = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit());
    d.repo.contains('/') && d.git_ref.starts_with("refs/heads/") && hex(&d.old_sha) && hex(&d.new_sha)
}

impl RequestCtx {
    pub(super) async fn pr_open(
        &self,
        key: &str,
        p: nanode_proto::daemon::PrOpen,
    ) -> StoreResult<StoredResponse> {
        const METHOD: &str = "pr.open";
        let thread = self.core.store.thread(self.thread_id).await?;
        let repo = thread.as_ref().and_then(ThreadRow::repo);
        let Some((owner, name)) = p.repo.split_once('/') else {
            return self
                .refuse(key, METHOD, ErrorCode::InvalidRequest, "repo must be owner/name.")
                .await;
        };
        let attached = repo.as_ref().is_some_and(|r| {
            RepoName {
                owner: r.owner.clone(),
                name: r.name.clone(),
            }
            .same_as(owner, name)
        });
        let Some(repo) = repo.filter(|_| attached) else {
            return self
                .refuse(
                    key,
                    METHOD,
                    ErrorCode::RepoNotAttached,
                    "The repository is not the thread's.",
                )
                .await;
        };
        let name = RepoName {
            owner: repo.owner.clone(),
            name: repo.name.clone(),
        };
        // The check at use, on every pull request, so a removed link or lost
        // push access stops working (client-protocol.md, Linking GitHub).
        match crate::github::access::repo_access(&self.core, self.user_id, &name).await? {
            crate::seams::RepoAccess::Allowed { .. } => {}
            crate::seams::RepoAccess::Refused => {
                return self
                    .refuse(
                        key,
                        METHOD,
                        ErrorCode::RepoNotAccessible,
                        "The repository is not one the user has linked, or their GitHub account can no longer push to it.",
                    )
                    .await;
            }
            crate::seams::RepoAccess::GitHubFailed => {
                tracing::warn!(thread_id = %self.thread_id, "pr.open: the access check could not ask GitHub");
                return self
                    .refuse(
                        key,
                        METHOD,
                        ErrorCode::GithubError,
                        "GitHub did not answer as expected.",
                    )
                    .await;
            }
        }
        let head = p.head.clone();
        let pr = NewPullRequest {
            head: p.head,
            base: p.base,
            title: p.title.clone(),
            body: p.body,
            draft: p.draft.unwrap_or(false),
        };
        match self.core.github.open_pull_request(&name, &pr).await {
            Ok(opened) => {
                let result = serde_json::to_value(PrOpenResult {
                    url: opened.url.clone(),
                    number: opened.number,
                })
                .map_err(|e| StoreError::Corrupt(e.to_string()))?;
                // Phase 6: the pull request goes on the head branch's watch.
                if let Ok(number) = i64::try_from(opened.number)
                    && let Err(e) = self
                        .core
                        .store
                        .record_pull_request(self.thread_id, &name.full_name(), &head, number)
                        .await
                {
                    tracing::warn!(thread_id = %self.thread_id, error = %e, "pr.open: recording the watch failed");
                }
                let artifact = LinkedArtifact {
                    kind: ArtifactKind::PullRequest,
                    title: p.title,
                    url: opened.url,
                };
                self.link(key, METHOD, artifact, result).await
            }
            Err(e) => {
                let message = match &e {
                    GitHubError::Rejected { message } => {
                        format!("GitHub refused the pull request: {message}")
                    }
                    GitHubError::NotAccessible => {
                        "Nanode's GitHub App cannot reach the repository.".to_owned()
                    }
                    GitHubError::NotConfigured => "No GitHub App is configured.".to_owned(),
                    GitHubError::Upstream { .. } => "GitHub did not answer as expected.".to_owned(),
                };
                self.refuse(key, METHOD, ErrorCode::GithubError, message).await
            }
        }
    }
}
