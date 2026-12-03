//! The GitHub App client. Placeholder holding the signatures the rest of
//! the control plane calls; `docs/specs/p1-proxies.md` fills it in.

use async_trait::async_trait;

use crate::config::Config;
use crate::seams::{GitHubApi, GitHubError, NewPullRequest, PullRequest, RepoName};

/// Talks to GitHub as Nanode's App.
#[derive(Debug, Clone)]
pub struct GitHubClient {}

impl GitHubClient {
    /// A client from the `GITHUB_*` settings. With no App configured every
    /// call answers [`GitHubError::NotConfigured`].
    pub fn new(_config: &Config, _http: reqwest::Client) -> Result<Self, GitHubError> {
        Ok(Self {})
    }
}

#[async_trait]
impl GitHubApi for GitHubClient {
    async fn accessible(&self, _repo: &RepoName) -> Result<bool, GitHubError> {
        Err(GitHubError::NotConfigured)
    }

    async fn default_branch(&self, _repo: &RepoName) -> Result<String, GitHubError> {
        Err(GitHubError::NotConfigured)
    }

    async fn git_token(&self, _repo: &RepoName) -> Result<String, GitHubError> {
        Err(GitHubError::NotConfigured)
    }

    async fn open_pull_request(
        &self,
        _repo: &RepoName,
        _pr: &NewPullRequest,
    ) -> Result<PullRequest, GitHubError> {
        Err(GitHubError::NotConfigured)
    }
}
