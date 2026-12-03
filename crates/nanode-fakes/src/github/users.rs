//! GitHub users, the App's install and authorise pages, the code exchange
//! and the routes a user's token reaches.
//!
//! Sources (GitHub Docs, read 2026-12-03):
//! - "Generating a user access token for a GitHub App": the authorise URL
//!   `GET /login/oauth/authorize` (`client_id`, `redirect_uri`, `state`);
//!   the browser comes back to the callback with `code` and `state`; the
//!   exchange `POST /login/oauth/access_token` (`client_id`,
//!   `client_secret`, `code`, `redirect_uri`) answers
//!   `access_token=ghu_…&expires_in=28800&refresh_token=ghr_…&refresh_token_expires_in=15897600&scope=&token_type=bearer`,
//!   or JSON with `Accept: application/json`; a code lives ten minutes and
//!   is used once.
//! - "Troubleshooting OAuth app access token request errors": errors are
//!   answered with status 200 and an `error` field:
//!   `incorrect_client_credentials`, `redirect_uri_mismatch`,
//!   `bad_verification_code`.
//! - "Troubleshooting authorization request errors": a `redirect_uri` that
//!   does not match sends the browser to the registered callback URL with
//!   `error=redirect_uri_mismatch` and the `state`.
//! - "About the setup URL" / "About the user authorization callback URL":
//!   with "Request user authorization (OAuth) during installation" on, the
//!   install flow ends at the callback URL with `code`, `installation_id`,
//!   `setup_action=install` and the `state` given to the install page.
//! - "REST API endpoints for GitHub App installations": `GET
//!   /user/installations` (`{total_count, installations}`) lists the App's
//!   installations the user can reach; `GET
//!   /user/installations/{id}/repositories` (`{total_count,
//!   repository_selection, repositories}`) gives each repository with the
//!   user's `permissions` (`admin`, `maintain`, `push`, `triage`, `pull`).
//! - "REST API endpoints for collaborators", "Get repository permissions
//!   for a user": `{permission, role_name, user}`; `permission` is `admin`,
//!   `write`, `read` or `none` (`maintain` reads as `write`, `triage` as
//!   `read`); `role_name` is the role itself. Metadata read is enough.

use std::collections::BTreeMap;

use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use url::Url;

use super::{Credential, FakeGitHub, Shared, World};
use crate::keys::random_hex;

/// How long a code lives ("Generating a user access token": ten minutes).
const CODE_TTL_SECS: i64 = 600;
/// How long a user token lives (`expires_in`, eight hours).
const USER_TOKEN_TTL_SECS: i64 = 28_800;
/// `refresh_token_expires_in` (six months).
const REFRESH_TTL_SECS: i64 = 15_897_600;

/// The session cookie's name. Guess: GitHub's own cookie is
/// `user_session`; how GitHub reads it does not matter to Nanode.
pub const SESSION_COOKIE: &str = "user_session";

/// A GitHub user, as [`FakeGitHub::create_user`] returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserInfo {
    /// The numeric id.
    pub id: u64,
    /// The login.
    pub login: String,
    /// The browser session: send `Cookie: user_session=<this>` to the
    /// install and authorise pages.
    pub session: String,
}

impl UserInfo {
    /// The `Cookie` header value for the user's browser.
    pub fn cookie(&self) -> String {
        format!("{SESSION_COOKIE}={}", self.session)
    }
}

pub(crate) struct User {
    pub id: u64,
    pub login: String,
    pub session: String,
}

pub(crate) struct OAuthCode {
    pub app_id: u64,
    pub user_id: u64,
    /// The `redirect_uri` the authorise page was given, if any.
    pub redirect_uri: Option<String>,
    pub expires_at: DateTime<Utc>,
}

pub(crate) struct UserToken {
    pub app_id: u64,
    pub user_id: u64,
    pub expires_at: DateTime<Utc>,
}

/// GitHub's role names, strongest first.
const ROLES: &[&str] = &["admin", "maintain", "write", "triage", "read"];

/// `permissions` of a repository for a role.
fn role_permissions(role: Option<&str>) -> Value {
    let rank = role.and_then(|r| ROLES.iter().position(|x| *x == r));
    let at_least = |r: &str| {
        let need = ROLES.iter().position(|x| *x == r).unwrap_or(0);
        rank.is_some_and(|have| have <= need)
    };
    json!({
        "admin": at_least("admin"),
        "maintain": at_least("maintain"),
        "push": at_least("write"),
        "triage": at_least("triage"),
        "pull": at_least("read"),
    })
}

/// `permission` of "Get repository permissions for a user" for a role.
fn base_permission(role: Option<&str>) -> &'static str {
    match role {
        Some("admin") => "admin",
        Some("maintain" | "write") => "write",
        Some("triage" | "read") => "read",
        _ => "none",
    }
}

impl World {
    pub(crate) fn user(&self, id: u64) -> Option<&User> {
        self.users.iter().find(|u| u.id == id)
    }

    pub(crate) fn user_by_login(&self, login: &str) -> Option<&User> {
        self.users.iter().find(|u| u.login.eq_ignore_ascii_case(login))
    }

    /// The user's role on a repository: what a test set, else `admin` on
    /// the repositories of the account named like the user.
    pub(crate) fn role(&self, repo_id: u64, user_id: u64) -> Option<String> {
        if let Some(r) = self.roles.get(&(repo_id, user_id)) {
            // An empty role is one a test took away.
            return (!r.is_empty()).then(|| r.clone());
        }
        let user = self.user(user_id)?;
        let repo = self.repos.iter().find(|r| r.id == repo_id)?;
        repo.owner
            .eq_ignore_ascii_case(&user.login)
            .then(|| "admin".to_owned())
    }

    /// The App's installations the user can reach: on the user's own
    /// account, or reaching a repository the user has a role on.
    /// Guess: GitHub's rule ("explicit permission (:read, :write, or
    /// :admin)") read this way.
    pub(crate) fn user_installations(&self, app_id: u64, user_id: u64) -> Vec<u64> {
        let login = self.user(user_id).map(|u| u.login.clone()).unwrap_or_default();
        self.installations
            .iter()
            .filter(|i| i.app_id == app_id)
            .filter(|i| {
                i.account.eq_ignore_ascii_case(&login)
                    || self
                        .installation_repos(i)
                        .iter()
                        .any(|r| self.role(*r, user_id).is_some())
            })
            .map(|i| i.id)
            .collect()
    }

    fn session_user(&self, headers: &HeaderMap) -> Option<u64> {
        let cookies = headers.get_all("cookie");
        for v in cookies {
            let Ok(v) = v.to_str() else { continue };
            for part in v.split(';') {
                if let Some((k, val)) = part.trim().split_once('=')
                    && k == SESSION_COOKIE
                    && let Some(u) = self.users.iter().find(|u| u.session == val)
                {
                    return Some(u.id);
                }
            }
        }
        None
    }
}

impl FakeGitHub {
    /// Creates a GitHub user with a browser session.
    pub fn create_user(&self, login: &str) -> UserInfo {
        let mut w = self.shared.world();
        let id = w.next();
        let session = random_hex(24);
        w.users.push(User {
            id,
            login: login.to_owned(),
            session: session.clone(),
        });
        UserInfo {
            id,
            login: login.to_owned(),
            session,
        }
    }

    /// Changes a user's login (GitHub lets a user rename; the old login is
    /// then free for someone else). False when unknown.
    pub fn rename_user(&self, user_id: u64, login: &str) -> bool {
        let mut w = self.shared.world();
        match w.users.iter_mut().find(|u| u.id == user_id) {
            Some(u) => {
                u.login = login.to_owned();
                true
            }
            None => false,
        }
    }

    /// Sets the user's role on a repository (`admin`, `maintain`, `write`,
    /// `triage` or `read`), or removes it (`None`).
    pub fn set_role(
        &self,
        owner: &str,
        name: &str,
        user_id: u64,
        role: Option<&str>,
    ) -> Result<(), super::FakeError> {
        let mut w = self.shared.world();
        let repo_id = w
            .repo(owner, name)
            .map(|r| r.id)
            .ok_or_else(|| super::FakeError::NotFound(format!("repository {owner}/{name}")))?;
        match role {
            Some(r) if ROLES.contains(&r) => {
                w.roles.insert((repo_id, user_id), r.to_owned());
            }
            Some(r) => return Err(super::FakeError::NotFound(format!("role {r}"))),
            // An explicit "no role" also overrides the owner's admin.
            None => {
                w.roles.insert((repo_id, user_id), String::new());
            }
        }
        Ok(())
    }

    /// A user token for the App, as the code exchange would issue it.
    pub fn mint_user_token(&self, app_id: u64, user_id: u64) -> String {
        let mut w = self.shared.world();
        issue_user_token(&mut w, app_id, user_id).0
    }

    /// Every user token issued so far.
    pub fn issued_user_tokens(&self) -> Vec<String> {
        self.shared.world().user_tokens.keys().cloned().collect()
    }

    /// Every code issued so far and not yet exchanged.
    pub fn pending_codes(&self) -> Vec<String> {
        self.shared.world().codes.keys().cloned().collect()
    }
}

/// `ghu_` and 36 letters and digits ("About authentication with a GitHub
/// App": token prefixes).
fn new_user_token() -> (String, String) {
    (format!("ghu_{}", alnum(36)), format!("ghr_{}", alnum(76)))
}

fn alnum(n: usize) -> String {
    const SET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let bytes = hex::decode(random_hex(2 * n)).unwrap_or_default();
    bytes
        .iter()
        .map(|b| SET[usize::from(*b) % SET.len()] as char)
        .collect()
}

fn issue_user_token(w: &mut World, app_id: u64, user_id: u64) -> (String, String) {
    let (token, refresh) = new_user_token();
    w.user_tokens.insert(
        token.clone(),
        UserToken {
            app_id,
            user_id,
            expires_at: Utc::now() + chrono::Duration::seconds(USER_TOKEN_TTL_SECS),
        },
    );
    (token, refresh)
}

/// Checks a `ghu_` bearer token: the credential and, when it is good, the
/// user and App.
pub(crate) fn authenticate_user(s: &Shared, value: &str) -> (Credential, Option<(u64, u64)>) {
    let w = s.world();
    match w.user_tokens.get(value) {
        None => (Credential::Invalid("unknown user token".to_owned()), None),
        Some(t) if t.expires_at <= Utc::now() => (
            Credential::UserToken {
                user_id: t.user_id,
                expired: true,
            },
            None,
        ),
        Some(t) => (
            Credential::UserToken {
                user_id: t.user_id,
                expired: false,
            },
            Some((t.user_id, t.app_id)),
        ),
    }
}

fn query(uri: &Uri) -> BTreeMap<String, String> {
    uri.query()
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default()
}

fn page(status: u16, body: &str) -> Response {
    (
        axum::http::StatusCode::from_u16(status).unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR),
        [("content-type", "text/html; charset=utf-8")],
        format!("<!DOCTYPE html><title>GitHub</title><p>{body}</p>\n"),
    )
        .into_response()
}

fn redirect(to: &str) -> Response {
    (
        axum::http::StatusCode::FOUND,
        [
            ("location", to.to_owned()),
            ("content-type", "text/html; charset=utf-8".to_owned()),
        ],
        String::new(),
    )
        .into_response()
}

fn with_params(base: &str, params: &[(&str, &str)]) -> Option<String> {
    let mut u = Url::parse(base).ok()?;
    {
        let mut q = u.query_pairs_mut();
        for (k, v) in params {
            q.append_pair(k, v);
        }
    }
    Some(u.to_string())
}

/// Whether `given` may stand for the registered callback URL: the same
/// scheme, host and port, and the same path or one below it ("Generating
/// a user access token for a GitHub App": `redirect_uri`).
fn redirect_matches(registered: &str, given: &str) -> bool {
    let (Ok(r), Ok(g)) = (Url::parse(registered), Url::parse(given)) else {
        return false;
    };
    let path_ok = g.path() == r.path()
        || g.path()
            .starts_with(&format!("{}/", r.path().trim_end_matches('/')));
    r.scheme() == g.scheme()
        && r.host_str() == g.host_str()
        && r.port_or_known_default() == g.port_or_known_default()
        && path_ok
}

/// The web routes on the git listener. `None` when the path is not one of
/// them.
pub(crate) fn web(
    s: &Shared,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Option<(Credential, Response)> {
    let seg: Vec<&str> = uri
        .path()
        .trim_start_matches('/')
        .trim_end_matches('/')
        .split('/')
        .collect();
    let q = query(uri);
    match (method.as_str(), seg.as_slice()) {
        ("GET", ["apps", slug, "installations", "new"]) => Some(install_page(s, slug, uri, headers, &q)),
        ("GET", ["login", "oauth", "authorize"]) => Some(authorize_page(s, uri, headers, &q)),
        ("POST", ["login", "oauth", "access_token"]) => Some(exchange(s, uri, headers, body)),
        ("GET", ["login"]) => Some((Credential::None, page(200, "Sign in to GitHub"))),
        _ => None,
    }
}

fn to_login(uri: &Uri) -> Response {
    let back = uri
        .path_and_query()
        .map_or_else(|| uri.path().to_owned(), |p| p.to_string());
    let encoded: String = url::form_urlencoded::byte_serialize(back.as_bytes()).collect();
    redirect(&format!("/login?return_to={encoded}"))
}

/// The install page: the user installs (the fake takes the App's
/// installation the user reaches, newest first) and, with user
/// authorisation during installation on, the browser goes to the callback
/// URL with `code`, `installation_id`, `setup_action=install` and `state`.
fn install_page(
    s: &Shared,
    slug: &str,
    uri: &Uri,
    headers: &HeaderMap,
    q: &BTreeMap<String, String>,
) -> (Credential, Response) {
    let mut w = s.world();
    let Some(user_id) = w.session_user(headers) else {
        return (Credential::None, to_login(uri));
    };
    let cred = Credential::Session { user_id };
    let Some((app_id, callback)) = w
        .apps
        .iter()
        .find(|a| a.slug.eq_ignore_ascii_case(slug))
        .map(|a| (a.id, a.callback_url.clone()))
    else {
        return (cred, page(404, "Not Found"));
    };
    let Some(callback) = callback else {
        // Guess: an App with no callback URL ends the install on GitHub.
        return (cred, page(200, "Installed. This App has no callback URL."));
    };
    let installation = w.user_installations(app_id, user_id).into_iter().max();
    let code = new_code(&mut w, app_id, user_id, None);
    let mut params: Vec<(&str, String)> = vec![("code", code)];
    if let Some(i) = installation {
        params.push(("installation_id", i.to_string()));
    }
    params.push(("setup_action", "install".to_owned()));
    if let Some(state) = q.get("state") {
        params.push(("state", state.clone()));
    }
    let borrowed: Vec<(&str, &str)> = params.iter().map(|(k, v)| (*k, v.as_str())).collect();
    match with_params(&callback, &borrowed) {
        Some(to) => (cred, redirect(&to)),
        None => (cred, page(500, "Bad callback URL")),
    }
}

fn new_code(w: &mut World, app_id: u64, user_id: u64, redirect_uri: Option<String>) -> String {
    // Guess: GitHub's codes are 20 hex characters.
    let code = random_hex(10);
    w.codes.insert(
        code.clone(),
        OAuthCode {
            app_id,
            user_id,
            redirect_uri,
            expires_at: Utc::now() + chrono::Duration::seconds(CODE_TTL_SECS),
        },
    );
    code
}

/// The authorise page: the user approves at once.
fn authorize_page(
    s: &Shared,
    uri: &Uri,
    headers: &HeaderMap,
    q: &BTreeMap<String, String>,
) -> (Credential, Response) {
    let mut w = s.world();
    let Some(user_id) = w.session_user(headers) else {
        return (Credential::None, to_login(uri));
    };
    let cred = Credential::Session { user_id };
    let Some((app_id, callback)) = q
        .get("client_id")
        .and_then(|c| w.apps.iter().find(|a| &a.client_id == c))
        .map(|a| (a.id, a.callback_url.clone()))
    else {
        return (cred, page(404, "Not Found"));
    };
    let Some(callback) = callback else {
        return (cred, page(404, "Not Found"));
    };
    let state = q.get("state").cloned();
    let given = q.get("redirect_uri").cloned();
    if let Some(g) = &given
        && !redirect_matches(&callback, g)
    {
        let mut params = vec![
            ("error", "redirect_uri_mismatch".to_owned()),
            (
                "error_description",
                "The redirect_uri MUST match the registered callback URL for this application.".to_owned(),
            ),
            (
                "error_uri",
                "https://docs.github.com/apps/managing-oauth-apps/troubleshooting-authorization-request-errors/#redirect-uri-mismatch".to_owned(),
            ),
        ];
        if let Some(st) = &state {
            params.push(("state", st.clone()));
        }
        let borrowed: Vec<(&str, &str)> = params.iter().map(|(k, v)| (*k, v.as_str())).collect();
        return match with_params(&callback, &borrowed) {
            Some(to) => (cred, redirect(&to)),
            None => (cred, page(500, "Bad callback URL")),
        };
    }
    let target = given.clone().unwrap_or(callback);
    let code = new_code(&mut w, app_id, user_id, given);
    let mut params = vec![("code", code)];
    if let Some(st) = state {
        params.push(("state", st));
    }
    let borrowed: Vec<(&str, &str)> = params.iter().map(|(k, v)| (*k, v.as_str())).collect();
    match with_params(&target, &borrowed) {
        Some(to) => (cred, redirect(&to)),
        None => (cred, page(500, "Bad callback URL")),
    }
}

/// `POST /login/oauth/access_token`.
fn exchange(s: &Shared, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> (Credential, Response) {
    let mut params = query(uri);
    params.extend(url::form_urlencoded::parse(body).map(|(k, v)| (k.into_owned(), v.into_owned())));
    let wants_json = headers
        .get("accept")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|a| a.contains("json"));
    let answer = |fields: Vec<(&str, Value)>| -> Response {
        if wants_json {
            let obj: serde_json::Map<String, Value> =
                fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
            (
                axum::http::StatusCode::OK,
                [("content-type", "application/json; charset=utf-8")],
                Value::Object(obj).to_string(),
            )
                .into_response()
        } else {
            let mut ser = url::form_urlencoded::Serializer::new(String::new());
            for (k, v) in fields {
                let text = match v {
                    Value::String(t) => t,
                    other => other.to_string(),
                };
                ser.append_pair(k, &text);
            }
            (
                axum::http::StatusCode::OK,
                [("content-type", "application/x-www-form-urlencoded; charset=utf-8")],
                ser.finish(),
            )
                .into_response()
        }
    };
    let error = |code: &str, description: &str, docs: &str| {
        answer(vec![
            ("error", json!(code)),
            ("error_description", json!(description)),
            ("error_uri", json!(docs)),
        ])
    };
    let mut w = s.world();
    let app = params
        .get("client_id")
        .and_then(|c| w.apps.iter().find(|a| &a.client_id == c))
        .filter(|a| {
            params
                .get("client_secret")
                .is_some_and(|sec| *sec == a.client_secret)
        })
        .map(|a| (a.id, a.callback_url.clone()));
    let Some((app_id, callback)) = app else {
        return (
            Credential::Invalid("bad client credentials".to_owned()),
            error(
                "incorrect_client_credentials",
                "The client_id and/or client_secret passed are incorrect.",
                "https://docs.github.com/apps/managing-oauth-apps/troubleshooting-oauth-app-access-token-request-errors/#incorrect-client-credentials",
            ),
        );
    };
    let bad_code = || {
        error(
            "bad_verification_code",
            "The code passed is incorrect or expired.",
            "https://docs.github.com/apps/managing-oauth-apps/troubleshooting-oauth-app-access-token-request-errors/#bad-verification-code",
        )
    };
    let Some(code) = params.get("code").and_then(|c| w.codes.remove(c)) else {
        return (Credential::Invalid("unknown or used code".to_owned()), bad_code());
    };
    let cred = Credential::Session {
        user_id: code.user_id,
    };
    if code.app_id != app_id || code.expires_at <= Utc::now() {
        return (cred, bad_code());
    }
    if let Some(given) = params.get("redirect_uri") {
        let registered = code.redirect_uri.clone().or(callback).unwrap_or_default();
        if !redirect_matches(&registered, given) {
            return (
                cred,
                error(
                    "redirect_uri_mismatch",
                    "The redirect_uri MUST match the registered callback URL for this application.",
                    "https://docs.github.com/apps/managing-oauth-apps/troubleshooting-oauth-app-access-token-request-errors/#redirect-uri-mismatch",
                ),
            );
        }
    }
    let (token, refresh) = issue_user_token(&mut w, app_id, code.user_id);
    (
        cred,
        answer(vec![
            ("access_token", json!(token)),
            ("expires_in", json!(USER_TOKEN_TTL_SECS)),
            ("refresh_token", json!(refresh)),
            ("refresh_token_expires_in", json!(REFRESH_TTL_SECS)),
            ("scope", json!("")),
            ("token_type", json!("bearer")),
        ]),
    )
}

/// `GET /user`.
pub(crate) fn user_json(s: &Shared, w: &World, user_id: u64) -> Value {
    let login = w.user(user_id).map(|u| u.login.clone()).unwrap_or_default();
    json!({
        "login": login,
        "id": user_id,
        "node_id": format!("U_fake{user_id}"),
        "type": "User",
        "site_admin": false,
        "name": null,
        "html_url": format!("{}{login}", s.git_url),
        "url": format!("{}users/{login}", s.api_url),
    })
}

/// `GET /user/installations`.
pub(crate) fn list_user_installations(
    s: &Shared,
    user_id: u64,
    app_id: u64,
    q: &BTreeMap<String, String>,
) -> (u16, Value) {
    let w = s.world();
    let ids = w.user_installations(app_id, user_id);
    let all: Vec<Value> = w
        .installations
        .iter()
        .filter(|i| ids.contains(&i.id))
        .map(|i| super::rest::installation_json(s, &w, i))
        .collect();
    let total = all.len();
    (
        200,
        json!({"total_count": total, "installations": super::rest::paginate(all, q)}),
    )
}

/// `GET /user/installations/{id}/repositories`: the installation's
/// repositories the user has a role on, each with its `permissions`.
pub(crate) fn list_user_installation_repos(
    s: &Shared,
    user_id: u64,
    app_id: u64,
    installation: &str,
    q: &BTreeMap<String, String>,
) -> Option<Value> {
    let w = s.world();
    let id: u64 = installation.parse().ok()?;
    if !w.user_installations(app_id, user_id).contains(&id) {
        return None;
    }
    let inst = w.installations.iter().find(|i| i.id == id)?;
    let reach = w.installation_repos(inst);
    let all: Vec<Value> = w
        .repos
        .iter()
        .filter(|r| reach.contains(&r.id))
        .filter_map(|r| {
            let role = w.role(r.id, user_id).filter(|x| !x.is_empty())?;
            let mut v = super::rest::repo_json(s, &w, r);
            v["permissions"] = role_permissions(Some(&role));
            Some(v)
        })
        .collect();
    let total = all.len();
    Some(json!({
        "total_count": total,
        "repository_selection": if inst.repos.is_some() { "selected" } else { "all" },
        "repositories": super::rest::paginate(all, q),
    }))
}

/// "Get repository permissions for a user". `None`: no such user (404).
/// Guess: a user with no access gets `permission: none` rather than 404.
pub(crate) fn collaborator_permission(s: &Shared, w: &World, repo_id: u64, login: &str) -> Option<Value> {
    let user = w.user_by_login(login)?;
    let role = w.role(repo_id, user.id).filter(|x| !x.is_empty());
    let mut u = user_json(s, w, user.id);
    u["permissions"] = role_permissions(role.as_deref());
    Some(json!({
        "permission": base_permission(role.as_deref()),
        "role_name": role.unwrap_or_else(|| "none".to_owned()),
        "user": u,
    }))
}
