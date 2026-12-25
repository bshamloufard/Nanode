//! Who may use which repository: the checks of steps 1 and 2, made on
//! every request.

use axum::response::Response;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::Utc;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use nanode_proto::codes;
use nanode_proto::daemon::GIT_USERNAME;

use super::{GitProxyState, error, github_failed, unavailable};
use crate::github::{valid_owner, valid_repo_name};
use crate::seams::{GateError, GitHubError, RepoAccess, RepoName, ThreadGrant};
use crate::tokens::TokenKind;

/// The git token from `Authorization: Basic`, if the username is right.
fn basic_password(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, encoded) = value.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let decoded = STANDARD.decode(encoded.trim()).ok()?;
    let decoded = String::from_utf8(decoded).ok()?;
    let (user, password) = decoded.split_once(':')?;
    (user == GIT_USERNAME).then(|| password.to_owned())
}

/// What [`gate`] lets through: the thread's grant, its repository as
/// recorded, and the installation token for it.
pub(super) struct Gated {
    pub(super) grant: ThreadGrant,
    pub(super) repo: RepoName,
    pub(super) token: String,
}

/// Steps 1 and 2 of every request: the token, the thread, the repository,
/// and that the thread's user may use the repository now (the check at
/// use, `crate::github::access`), checked on every request so that a
/// removed link stops working at once. The installation token must be for
/// the installation the repository is linked through.
pub(super) async fn gate(
    s: &GitProxyState,
    headers: &HeaderMap,
    owner: &str,
    repo: &str,
) -> Result<Gated, Response> {
    let (grant, repo) = gate_thread(s, headers, owner, repo).await?;
    let installation_id = match s.backend.repo_access(grant.user_id, &repo).await {
        Ok(RepoAccess::Allowed { installation_id }) => installation_id,
        Ok(RepoAccess::Refused) => {
            tracing::warn!(
                thread_id = %grant.thread_id,
                "git proxy: the thread's user may not use the repository"
            );
            return Err(not_accessible());
        }
        Ok(RepoAccess::GitHubFailed) => {
            return Err(github_failed(
                "access check",
                &GitHubError::Upstream { status: None },
            ));
        }
        Err(_) => return Err(unavailable()),
    };
    let token = match s.github.git_token(&repo).await {
        Ok(t) => t,
        Err(GitHubError::NotAccessible) => return Err(not_accessible()),
        Err(e) => return Err(github_failed("installation token", &e)),
    };
    if token.installation_id != installation_id {
        tracing::warn!(
            thread_id = %grant.thread_id,
            installation_id = token.installation_id,
            "git proxy: the repository's installation is not the one it is linked through"
        );
        return Err(not_accessible());
    }
    Ok(Gated {
        grant,
        repo,
        token: token.token,
    })
}

fn not_accessible() -> Response {
    error(
        StatusCode::FORBIDDEN,
        codes::REPO_NOT_ACCESSIBLE,
        "The repository is not one the user has linked, or their GitHub account can no longer push to it.",
    )
}

/// The token, the thread and the repository's name.
async fn gate_thread(
    s: &GitProxyState,
    headers: &HeaderMap,
    owner: &str,
    repo: &str,
) -> Result<(ThreadGrant, RepoName), Response> {
    let password = basic_password(headers).ok_or_else(challenge)?;
    let claims = s
        .signer
        .verify(&password, TokenKind::Git, Utc::now())
        .map_err(|e| {
            tracing::info!(reason = %e, "git proxy: token refused");
            challenge()
        })?;
    let grant = s.backend.authorize(&claims).await.map_err(|e| match e {
        GateError::Unauthorized => challenge(),
        GateError::BudgetExceeded => error(
            StatusCode::PAYMENT_REQUIRED,
            codes::BUDGET_EXCEEDED,
            "The thread or monthly budget is spent.",
        ),
        GateError::ThreadNotRunning => error(
            StatusCode::FORBIDDEN,
            codes::THREAD_NOT_RUNNING,
            "The thread is not waking, active or pausing.",
        ),
        GateError::Unavailable => unavailable(),
    })?;
    let name = repo.strip_suffix(".git").ok_or_else(not_attached)?;
    if !valid_owner(owner) || !valid_repo_name(name) {
        return Err(not_attached());
    }
    let attached = grant
        .repo
        .clone()
        .filter(|r| r.same_as(owner, name) && valid_owner(&r.owner) && valid_repo_name(&r.name))
        .ok_or_else(not_attached)?;
    Ok((grant, attached))
}

fn challenge() -> Response {
    let mut r = error(
        StatusCode::UNAUTHORIZED,
        codes::UNAUTHORIZED,
        "Missing or invalid git token.",
    );
    r.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Basic realm=\"nanode\""),
    );
    r
}

fn not_attached() -> Response {
    error(
        StatusCode::NOT_FOUND,
        codes::REPO_NOT_ATTACHED,
        "This repository is not the thread's repository.",
    )
}
