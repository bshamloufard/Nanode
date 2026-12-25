//! The check at use: may this user use this repository now
//! (client-protocol.md, Linking GitHub; decision 0019, rule 3).
//!
//! All of these must hold:
//!
//! 1. the repository is in the user's linked set
//!    (`github_installation_repos`);
//! 2. the installation GitHub reports for it is the one it was linked
//!    through;
//! 3. GitHub, asked with that installation's token for the linked login's
//!    permission on the repository ("Get repository permissions for a
//!    user"), answers `write` or `admin` and names the GitHub user id that
//!    was linked, so a login now held by someone else does not pass.
//!
//! GitHub's answer to 2 and 3 is kept per user and repository: a yes for
//! [`crate::tunables::Tunables::github_access_ttl`], a no for the shorter
//! [`crate::tunables::Tunables::github_refusal_ttl`]. A failure to ask is never
//! kept and never a pass.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

use nanode_proto::client::GithubRepos;
use uuid::Uuid;

use crate::core::Core;
use crate::seams::{GitHubError, RepoAccess, RepoName};
use crate::store::StoreResult;

/// The linking flow's HTTP client and the caches of GitHub's answers.
pub struct GitHubState {
    /// For the linking flow's calls as the GitHub user. Follows no
    /// redirect.
    pub(crate) http: reqwest::Client,
    access: Mutex<HashMap<(Uuid, String), Verdict>>,
    repos: Mutex<HashMap<Uuid, (Instant, GithubRepos)>>,
    /// Each user's `install-url` calls of the last minute.
    pub(crate) install_urls: crate::rate::PerMinute,
}

impl std::fmt::Debug for GitHubState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitHubState").finish_non_exhaustive()
    }
}

/// GitHub's answer for one user and repository, and what it was asked
/// about.
#[derive(Clone, Copy)]
struct Verdict {
    github_user_id: i64,
    installation_id: i64,
    allowed: bool,
    at: Instant,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl GitHubState {
    /// Empty caches; `http` must not follow redirects.
    pub fn new(http: reqwest::Client) -> Self {
        Self {
            http,
            access: Mutex::new(HashMap::new()),
            repos: Mutex::new(HashMap::new()),
            install_urls: crate::rate::PerMinute::default(),
        }
    }

    /// Forget everything kept for the user (the link changed).
    pub fn forget_user(&self, user_id: Uuid) {
        lock(&self.access).retain(|(u, _), _| *u != user_id);
        lock(&self.repos).remove(&user_id);
    }

    /// Forget every kept answer (an installation changed on GitHub).
    pub fn forget_all(&self) {
        lock(&self.access).clear();
        lock(&self.repos).clear();
    }

    pub(crate) fn cached_repos(&self, user_id: Uuid, ttl: std::time::Duration) -> Option<GithubRepos> {
        let map = lock(&self.repos);
        map.get(&user_id)
            .filter(|(at, _)| at.elapsed() < ttl)
            .map(|(_, r)| r.clone())
    }

    pub(crate) fn keep_repos(&self, user_id: Uuid, repos: GithubRepos) {
        let mut map = lock(&self.repos);
        // Bounded: entries older than a few minutes are useless anyway.
        if map.len() > 10_000 {
            map.clear();
        }
        map.insert(user_id, (Instant::now(), repos));
    }
}

/// May `user_id` use `repo` now? `Err` only for a database failure.
pub async fn repo_access(core: &Core, user_id: Uuid, repo: &RepoName) -> StoreResult<RepoAccess> {
    if !super::valid_owner(&repo.owner) || !super::valid_repo_name(&repo.name) {
        return Ok(RepoAccess::Refused);
    }
    let Some(link) = core.store.github_link(user_id).await? else {
        return Ok(RepoAccess::Refused);
    };
    let Some(row) = core.store.linked_repo(user_id, &repo.full_name()).await? else {
        return Ok(RepoAccess::Refused);
    };
    let Ok(installation_id) = u64::try_from(row.installation_id) else {
        return Ok(RepoAccess::Refused);
    };
    let key = (user_id, repo.full_name().to_ascii_lowercase());
    let ttl = |allowed: bool| {
        if allowed {
            core.tunables.github_access_ttl
        } else {
            core.tunables.github_refusal_ttl
        }
    };
    if let Some(v) = lock(&core.github_state.access).get(&key).copied()
        && v.github_user_id == link.github_user_id
        && v.installation_id == row.installation_id
        && v.at.elapsed() < ttl(v.allowed)
    {
        return Ok(verdict(v.allowed, installation_id));
    }
    let allowed = match ask_github(
        core,
        repo,
        installation_id,
        &link.github_login,
        link.github_user_id,
    )
    .await
    {
        Ok(allowed) => allowed,
        Err(()) => return Ok(RepoAccess::GitHubFailed),
    };
    let mut map = lock(&core.github_state.access);
    if map.len() > 50_000 {
        map.clear();
    }
    map.insert(
        key,
        Verdict {
            github_user_id: link.github_user_id,
            installation_id: row.installation_id,
            allowed,
            at: Instant::now(),
        },
    );
    Ok(verdict(allowed, installation_id))
}

fn verdict(allowed: bool, installation_id: u64) -> RepoAccess {
    if allowed {
        RepoAccess::Allowed { installation_id }
    } else {
        RepoAccess::Refused
    }
}

/// GitHub's part of the check: `Ok(false)` for a clear no, `Err` when
/// GitHub did not answer as expected.
async fn ask_github(
    core: &Core,
    repo: &RepoName,
    installation_id: u64,
    login: &str,
    github_user_id: i64,
) -> Result<bool, ()> {
    let failed = |e: GitHubError| match e {
        GitHubError::NotAccessible | GitHubError::NotConfigured => Ok(false),
        GitHubError::Rejected { .. } | GitHubError::Upstream { .. } => {
            tracing::info!(error = %e, "github: the access check could not ask GitHub");
            Err(())
        }
    };
    match core.github.installation(repo).await {
        Ok(Some(id)) if id == installation_id => {}
        Ok(_) => return Ok(false),
        Err(e) => return failed(e),
    }
    match core.github.collaborator_permission(repo, login).await {
        Ok(Some(c)) => Ok(c.can_push() && c.user_id == github_user_id),
        Ok(None) => Ok(false),
        Err(e) => failed(e),
    }
}
