//! GitHub in memory.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use nanode_control::seams::{
    Collaborator, GitHubApi, GitHubError, InstallationToken, Job, NewPullRequest, PullRequest, RepoMeta,
    RepoName,
};
use uuid::Uuid;

/// The installation [`MemGitHub`] reports for a repository it was not told
/// about.
pub const DEFAULT_INSTALLATION: u64 = 1;

/// The repository every test thread uses by default, on
/// [`DEFAULT_INSTALLATION`].
pub const DEFAULT_REPO: &str = "acme/web";

/// A stable GitHub id for a name (a login or `owner/name`).
pub fn github_id(name: &str) -> i64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in name.to_ascii_lowercase().bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    i64::try_from(h >> 12).unwrap_or(1).max(1)
}

/// The GitHub login [`TestApp::link`] gives a user.
pub fn login_of(user: Uuid) -> String {
    format!("gh-{}", &user.simple().to_string()[..12])
}

/// GitHub in memory: the App is installed on every repository (under
/// [`DEFAULT_INSTALLATION`] unless [`MemGitHub::install`] says otherwise),
/// `main` is the default branch, and every `open_pull_request` opens one.
/// Every login may push to every repository and is the GitHub user
/// [`github_id`] names, unless a test says otherwise. Whether a repository
/// is linked to a user is the database's business: a repository here is
/// "installed but not linked" until a test links it.
#[derive(Default)]
pub struct MemGitHub {
    pub opened: Mutex<Vec<(RepoName, NewPullRequest)>>,
    /// Installation per lower-case `owner/name`; `None` for "not installed".
    pub installs: Mutex<HashMap<String, Option<u64>>>,
    /// `(lower-case owner/name, login)` whose permission is only `read`.
    pub read_only: Mutex<Vec<(String, String)>>,
    /// Logins now held by another GitHub user.
    pub taken_over: Mutex<Vec<String>>,
    /// Permission checks fail as GitHub being down.
    pub permission_fails: std::sync::atomic::AtomicBool,
    /// Permission checks asked.
    pub permission_calls: AtomicU64,
    calls: AtomicU64,
}

impl MemGitHub {
    pub fn open_calls(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }

    /// Report `installation` (or none) for `owner/name`.
    pub fn install(&self, full_name: &str, installation: Option<u64>) {
        self.installs
            .lock()
            .unwrap()
            .insert(full_name.to_ascii_lowercase(), installation);
    }

    /// The repositories GitHub lists for `installation`: those
    /// [`MemGitHub::install`] put there, and [`DEFAULT_REPO`] on the default
    /// installation unless it was moved.
    pub fn repos_of(&self, installation: u64) -> Vec<String> {
        let installs = self.installs.lock().unwrap();
        let mut repos: Vec<String> = installs
            .iter()
            .filter(|(_, i)| **i == Some(installation))
            .map(|(r, _)| r.clone())
            .collect();
        if installation == DEFAULT_INSTALLATION && !installs.contains_key(DEFAULT_REPO) {
            repos.push(DEFAULT_REPO.to_owned());
        }
        repos.sort();
        repos
    }
}

#[async_trait]
impl GitHubApi for MemGitHub {
    async fn installation(&self, repo: &RepoName) -> Result<Option<u64>, GitHubError> {
        Ok(self
            .installs
            .lock()
            .unwrap()
            .get(&repo.full_name().to_ascii_lowercase())
            .copied()
            .unwrap_or(Some(DEFAULT_INSTALLATION)))
    }

    async fn collaborator_permission(
        &self,
        repo: &RepoName,
        _installation_id: u64,
        login: &str,
    ) -> Result<Option<Collaborator>, GitHubError> {
        self.permission_calls.fetch_add(1, Ordering::SeqCst);
        if self.permission_fails.load(Ordering::SeqCst) {
            return Err(GitHubError::Upstream { status: Some(502) });
        }
        let key = (repo.full_name().to_ascii_lowercase(), login.to_owned());
        let read_only = self.read_only.lock().unwrap().contains(&key);
        let taken = self.taken_over.lock().unwrap().iter().any(|l| l == login);
        Ok(Some(Collaborator {
            user_id: github_id(login) + i64::from(taken),
            permission: if read_only { "read" } else { "write" }.to_owned(),
        }))
    }

    async fn installation_repositories(
        &self,
        installation_id: u64,
    ) -> Result<Option<Vec<RepoMeta>>, GitHubError> {
        Ok(Some(
            self.repos_of(installation_id)
                .into_iter()
                .map(|full_name| RepoMeta {
                    id: github_id(&full_name),
                    full_name,
                    default_branch: "main".to_owned(),
                })
                .collect(),
        ))
    }

    async fn failed_jobs(
        &self,
        _repo: &RepoName,
        _run_id: u64,
        _attempt: u64,
    ) -> Result<Vec<Job>, GitHubError> {
        Err(GitHubError::NotConfigured)
    }

    async fn job_log(
        &self,
        _repo: &RepoName,
        _job_id: u64,
        _max_bytes: usize,
    ) -> Result<Vec<u8>, GitHubError> {
        Err(GitHubError::NotConfigured)
    }

    async fn default_branch(&self, _repo: &RepoName) -> Result<String, GitHubError> {
        Ok("main".to_owned())
    }

    async fn git_token(&self, _repo: &RepoName) -> Result<InstallationToken, GitHubError> {
        Err(GitHubError::NotConfigured)
    }

    async fn open_pull_request(
        &self,
        repo: &RepoName,
        pr: &NewPullRequest,
    ) -> Result<PullRequest, GitHubError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut opened = self.opened.lock().unwrap();
        opened.push((repo.clone(), pr.clone()));
        let number = opened.len() as u64;
        Ok(PullRequest {
            number,
            url: format!("https://github.example/{}/pull/{number}", repo.full_name()),
        })
    }
}
