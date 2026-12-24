//! The user's GitHub installations and how they are linked
//! (client-protocol.md, Account).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::secret::Secret;

/// `GET /v1/github/repos`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubRepos {
    /// The GitHub account the user linked; absent when nothing is linked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_login: Option<String>,
    /// The installations of Nanode's GitHub App the user reaches, with the
    /// repositories the user has linked in each.
    pub installations: Vec<GithubInstallation>,
}

/// One installation of the GitHub App.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubInstallation {
    /// GitHub's installation id.
    pub installation_id: i64,
    /// The account it is installed on (its login).
    pub account: String,
    /// The repositories it reaches.
    pub repos: Vec<GithubRepo>,
}

/// A repository an installation reaches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubRepo {
    /// Its owner.
    pub owner: String,
    /// Its name.
    pub name: String,
    /// Its default branch.
    pub default_branch: String,
}

/// `GET /v1/github/install-url`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallUrl {
    /// Where the user installs the GitHub App or adds repositories to it.
    /// Carries the linking `state`; a credential for ten minutes.
    pub url: Secret,
    /// Where a user whose repositories already have the App lets Nanode
    /// read again which of them they can reach. Carries the same `state`.
    pub authorize_url: Secret,
    /// When both stop working.
    #[serde(with = "crate::time::ts")]
    pub expires_at: DateTime<Utc>,
}

/// `POST /v1/github/link`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubLink {
    /// The link code the linking page showed. Works once, for the user who
    /// asked for the install URL, for ten minutes.
    pub code: Secret,
}
