//! The REST half of the fake GitHub.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use jsonwebtoken::{Algorithm, Validation};
use serde_json::{Map, Value, json};

use super::{
    API_VERSIONS, Credential, DOCS_URL, KNOWN_PERMISSIONS, Level, Pull, RecordedRequest, Repo, Shared,
    Surface, Token, World, grants, new_token, run_git,
};
use crate::keys::random_hex;

const PULLS_DOCS: &str = "https://docs.github.com/rest/pulls/pulls#create-a-pull-request";

pub(crate) fn router(s: Arc<Shared>) -> Router {
    Router::new().fallback(handle).with_state(s)
}

/// What the request authenticated as.
#[derive(Debug, Clone)]
pub(crate) enum Auth {
    None,
    App(u64),
    Installation(String),
    /// A user token: the user and the App it was issued for.
    User {
        user_id: u64,
        app_id: u64,
    },
}

/// An answer before it becomes a response.
pub(crate) struct Answer {
    status: u16,
    body: AnswerBody,
    headers: Vec<(&'static str, String)>,
}

enum AnswerBody {
    Json(Value),
    Text(String),
}

impl Answer {
    fn json(status: u16, v: Value) -> Self {
        Self {
            status,
            body: AnswerBody::Json(v),
            headers: Vec::new(),
        }
    }

    /// GitHub's error body.
    fn error(status: u16, message: &str) -> Self {
        Self::json(
            status,
            json!({"message": message, "documentation_url": DOCS_URL, "status": status.to_string()}),
        )
    }

    fn not_found() -> Self {
        Self::error(404, "Not Found")
    }

    fn bad_credentials() -> Self {
        Self::error(401, "Bad credentials")
    }

    fn not_accessible() -> Self {
        Self::error(403, "Resource not accessible by integration")
    }

    fn validation(errors: Value, docs: &str) -> Self {
        Self::json(
            422,
            json!({"message": "Validation Failed", "errors": errors, "documentation_url": docs, "status": "422"}),
        )
    }
}

fn header_str<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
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

async fn handle(
    State(s): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Some(key) = uri.path().strip_prefix(super::ci::LOG_PATH) {
        return log_download(&s, &method, &uri, &headers, key);
    }
    let (credential, answer) = dispatch(&s, &method, &uri, &headers, &body).await;
    s.world().record(RecordedRequest {
        seq: 0,
        surface: Surface::Api,
        method: method.to_string(),
        path: uri
            .path_and_query()
            .map_or_else(|| uri.path().to_owned(), |p| p.to_string()),
        headers: headers
            .iter()
            .map(|(k, v)| {
                (
                    k.as_str().to_owned(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect(),
        credential,
        basic_user: None,
        status: answer.status,
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
    });
    let status = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut resp = match answer.body {
        AnswerBody::Json(v) => (
            status,
            [("content-type", "application/json; charset=utf-8")],
            v.to_string(),
        )
            .into_response(),
        AnswerBody::Text(t) => (status, [("content-type", "text/plain; charset=utf-8")], t).into_response(),
    };
    let h = resp.headers_mut();
    let version = header_str(&headers, "x-github-api-version").unwrap_or("2022-11-28");
    let mut extra = vec![
        (
            "x-github-request-id",
            format!("FAKE:{}", random_hex(16).to_uppercase()),
        ),
        ("x-github-api-version-selected", version.to_owned()),
        ("x-ratelimit-limit", "5000".to_owned()),
        ("x-ratelimit-remaining", "4999".to_owned()),
        ("x-ratelimit-used", "1".to_owned()),
        ("x-ratelimit-reset", (Utc::now().timestamp() + 3600).to_string()),
        ("x-ratelimit-resource", "core".to_owned()),
    ];
    extra.extend(answer.headers);
    for (name, value) in extra {
        if let Ok(v) = HeaderValue::from_str(&value) {
            h.insert(name, v);
        }
    }
    resp
}

/// A log download URL: no credential is needed (the URL is the secret).
fn log_download(s: &Shared, method: &Method, uri: &Uri, headers: &HeaderMap, key: &str) -> Response {
    let authorized = headers.contains_key("authorization");
    let (status, body) = if method == Method::GET {
        super::ci::serve_log(s, key, authorized)
    } else {
        (405, Vec::new())
    };
    s.world().record(RecordedRequest {
        seq: 0,
        surface: Surface::Logs,
        method: method.to_string(),
        path: uri.path().to_owned(),
        headers: headers
            .iter()
            .map(|(k, v)| {
                (
                    k.as_str().to_owned(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect(),
        credential: if authorized {
            Credential::Invalid("authorization sent to a log URL".to_owned())
        } else {
            Credential::None
        },
        basic_user: None,
        status,
        body: Value::Null,
    });
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        [("content-type", "text/plain; charset=utf-8")],
        body,
    )
        .into_response()
}

/// Works out the credential. `Err` is the answer for a bad one.
fn authenticate(s: &Shared, headers: &HeaderMap) -> (Credential, Result<Auth, Answer>) {
    let Some(raw) = header_str(headers, "authorization") else {
        return (Credential::None, Ok(Auth::None));
    };
    let value = raw
        .strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .or_else(|| raw.strip_prefix("token "))
        .or_else(|| raw.strip_prefix("Token "))
        .unwrap_or("")
        .trim();
    if value.is_empty() {
        return (
            Credential::Invalid("unsupported authorization scheme".to_owned()),
            Err(Answer::bad_credentials()),
        );
    }
    if value.starts_with("ghs_") {
        let w = s.world();
        return match w.tokens.get(value) {
            None => (
                Credential::Invalid("unknown installation token".to_owned()),
                Err(Answer::bad_credentials()),
            ),
            Some(t) if t.expires_at <= Utc::now() => (
                Credential::InstallationToken {
                    installation_id: t.installation_id,
                    expired: true,
                },
                Err(Answer::bad_credentials()),
            ),
            Some(t) => (
                Credential::InstallationToken {
                    installation_id: t.installation_id,
                    expired: false,
                },
                Ok(Auth::Installation(value.to_owned())),
            ),
        };
    }
    if value.starts_with("ghu_") {
        return match super::users::authenticate_user(s, value) {
            (c, Some((user_id, app_id))) => (c, Ok(Auth::User { user_id, app_id })),
            (c, None) => (c, Err(Answer::bad_credentials())),
        };
    }
    if value.split('.').count() == 3 {
        // GitHub: a JWT must use the Bearer scheme.
        if !raw.to_ascii_lowercase().starts_with("bearer ") {
            return (
                Credential::Invalid("App JWT not sent as Bearer".to_owned()),
                // Guess: the wording.
                Err(Answer::error(401, "A JSON web token could not be decoded")),
            );
        }
        return match verify_app_jwt(s, value) {
            Ok(app_id) => (Credential::AppJwt { app_id }, Ok(Auth::App(app_id))),
            Err((reason, answer)) => (Credential::Invalid(reason), Err(answer)),
        };
    }
    (
        Credential::Invalid("neither a JWT nor an installation token".to_owned()),
        Err(Answer::bad_credentials()),
    )
}

/// Checks an App JWT as GitHub does; returns the App id.
fn verify_app_jwt(s: &Shared, jwt: &str) -> Result<u64, (String, Answer)> {
    let undecodable = |why: &str| {
        (
            why.to_owned(),
            Answer::error(401, "A JSON web token could not be decoded"),
        )
    };
    let header = jsonwebtoken::decode_header(jwt).map_err(|_| undecodable("bad JWT header"))?;
    if header.alg != Algorithm::RS256 {
        return Err(undecodable("JWT not RS256"));
    }
    let claims = jwt
        .split('.')
        .nth(1)
        .and_then(base64_url_decode)
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .ok_or_else(|| undecodable("bad JWT claims"))?;
    let iss = match &claims["iss"] {
        Value::String(v) => v.clone(),
        Value::Number(n) => n.to_string(),
        _ => {
            return Err((
                "JWT without iss".to_owned(),
                Answer::error(404, "Integration not found"),
            ));
        }
    };
    let w = s.world();
    let app = w
        .apps
        .iter()
        .find(|a| a.id.to_string() == iss || a.client_id == iss)
        .ok_or_else(|| {
            (
                format!("unknown iss {iss}"),
                Answer::error(404, "Integration not found"),
            )
        })?;
    let mut v = Validation::new(Algorithm::RS256);
    v.validate_exp = false;
    v.validate_aud = false;
    v.required_spec_claims.clear();
    jsonwebtoken::decode::<Value>(jwt, &app.key.decoding_key(), &v)
        .map_err(|_| undecodable("JWT signature does not verify"))?;
    let now = Utc::now().timestamp();
    let exp_bad = || {
        (
            "exp missing or past".to_owned(),
            Answer::error(
                401,
                "'Expiration time' claim ('exp') must be a numeric value representing the future time at which the assertion expires",
            ),
        )
    };
    let exp = claims["exp"].as_i64().ok_or_else(exp_bad)?;
    let iat = claims["iat"].as_i64().ok_or_else(|| {
        (
            "iat missing".to_owned(),
            // Guess: the wording for a missing iat.
            Answer::error(
                401,
                "'Issued at' claim ('iat') must be an Integer representing the time that the assertion was issued",
            ),
        )
    })?;
    if iat > now {
        return Err((
            "iat in the future".to_owned(),
            Answer::error(401, "'Issued at' claim ('iat') is in the future"),
        ));
    }
    if exp <= now {
        return Err(exp_bad());
    }
    // Guess: GitHub's documented rule is "no more than 10 minutes into the
    // future"; the fake also holds exp - iat to 10 minutes.
    if exp > now + 600 || exp - iat > 600 {
        return Err((
            "exp too far ahead".to_owned(),
            Answer::error(401, "'Expiration time' claim ('exp') is too far in the future"),
        ));
    }
    Ok(app.id)
}

fn base64_url_decode(s: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s.trim_end_matches('='))
        .ok()
}

async fn dispatch(
    s: &Arc<Shared>,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &Bytes,
) -> (Credential, Answer) {
    if header_str(headers, "user-agent").is_none_or(str::is_empty) {
        let (credential, _) = authenticate(s, headers);
        return (
            credential,
            Answer {
                status: 403,
                body: AnswerBody::Text(
                    "Request forbidden by administrative rules. Please make sure your request has a User-Agent header (https://docs.github.com/en/rest/overview/resources-in-the-rest-api#user-agent-required). Check https://developer.github.com for other possible causes.\n"
                        .to_owned(),
                ),
                headers: Vec::new(),
            },
        );
    }
    let (credential, auth) = authenticate(s, headers);
    if let Some(v) = header_str(headers, "x-github-api-version")
        && !API_VERSIONS.contains(&v)
    {
        // Guess: the wording.
        return (
            credential,
            Answer::error(400, &format!("API version {v} is not supported.")),
        );
    }
    let auth = match auth {
        Ok(a) => a,
        Err(answer) => return (credential, answer),
    };
    let path = uri.path().trim_end_matches('/');
    let seg: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let q = query(uri);
    let answer = match (method.as_str(), seg.as_slice()) {
        ("GET", ["app"]) => with_app(&auth, |app| get_app(s, app)),
        ("GET", ["app", "installations"]) => with_app(&auth, |app| list_installations(s, app)),
        ("GET", ["app", "installations", id]) => with_app(&auth, |app| get_installation(s, app, id)),
        ("POST", ["app", "installations", id, "access_tokens"]) => {
            with_app(&auth, |app| create_token(s, app, id, body))
        }
        ("GET", ["repos", owner, repo, "installation"]) => {
            with_app(&auth, |app| repo_installation(s, app, owner, repo))
        }
        ("GET", ["installation", "repositories"]) => {
            with_installation(&auth, |token| list_installation_repos(s, token, &q))
        }
        ("GET", ["repos", owner, repo]) => with_installation(&auth, |token| {
            in_repo(s, token, owner, repo, "metadata", Level::Read, |w, r| {
                Answer::json(200, repo_json(s, w, r))
            })
        }),
        ("POST", ["repos", owner, repo, "pulls"]) => match &auth {
            Auth::Installation(token) => create_pull(s, token, owner, repo, body).await,
            other => wrong_kind_for_installation(other),
        },
        ("GET", ["repos", owner, repo, "pulls"]) => with_installation(&auth, |token| {
            in_repo(s, token, owner, repo, "pull_requests", Level::Read, |w, r| {
                list_pulls(s, w, r, &q)
            })
        }),
        ("GET", ["repos", owner, repo, "pulls", number]) => with_installation(&auth, |token| {
            in_repo(
                s,
                token,
                owner,
                repo,
                "pull_requests",
                Level::Read,
                |w, r| match number
                    .parse::<u64>()
                    .ok()
                    .and_then(|n| w.pulls.iter().find(|p| p.repo_id == r.id && p.number == n))
                {
                    Some(p) => Answer::json(200, pull_json(s, w, r, p)),
                    None => Answer::not_found(),
                },
            )
        }),
        ("GET", ["user"]) => with_user(&auth, |user_id, _| {
            let w = s.world();
            Answer::json(200, super::users::user_json(s, &w, user_id))
        }),
        ("GET", ["user", "installations"]) => with_user(&auth, |user_id, app_id| {
            let (status, v) = super::users::list_user_installations(s, user_id, app_id, &q);
            Answer::json(status, v)
        }),
        ("GET", ["user", "installations", id, "repositories"]) => {
            with_user(
                &auth,
                |user_id, app_id| match super::users::list_user_installation_repos(s, user_id, app_id, id, &q)
                {
                    Some(v) => Answer::json(200, v),
                    None => Answer::not_found(),
                },
            )
        }
        ("GET", ["repos", owner, repo, "collaborators", login, "permission"]) => {
            with_installation(&auth, |token| {
                in_repo(s, token, owner, repo, "metadata", Level::Read, |w, r| {
                    match super::users::collaborator_permission(s, w, r.id, login) {
                        Some(v) => Answer::json(200, v),
                        None => Answer::not_found(),
                    }
                })
            })
        }
        (
            "GET",
            [
                "repos",
                owner,
                repo,
                "actions",
                "runs",
                run,
                "attempts",
                attempt,
                "jobs",
            ],
        ) => with_installation(&auth, |token| {
            in_repo(
                s,
                token,
                owner,
                repo,
                "actions",
                Level::Read,
                |w, r| match super::ci::jobs(s, w, r.id, run, Some(attempt), &q) {
                    Some(v) => Answer::json(200, v),
                    None => Answer::not_found(),
                },
            )
        }),
        ("GET", ["repos", owner, repo, "actions", "runs", run, "jobs"]) => {
            with_installation(&auth, |token| {
                in_repo(
                    s,
                    token,
                    owner,
                    repo,
                    "actions",
                    Level::Read,
                    |w, r| match super::ci::jobs(s, w, r.id, run, None, &q) {
                        Some(v) => Answer::json(200, v),
                        None => Answer::not_found(),
                    },
                )
            })
        }
        ("GET", ["repos", owner, repo, "actions", "jobs", job, "logs"]) => {
            with_installation(&auth, |token| {
                let mut found = None;
                let checked = in_repo(s, token, owner, repo, "actions", Level::Read, |w, r| {
                    found = super::ci::job_with_log(w, r.id, job);
                    Answer::json(200, Value::Null)
                });
                if checked.status != 200 {
                    return checked;
                }
                match found {
                    Some(job_id) => Answer {
                        status: 302,
                        body: AnswerBody::Text(String::new()),
                        headers: vec![("location", super::ci::new_log_url(s, job_id))],
                    },
                    None => Answer::not_found(),
                }
            })
        }
        _ => Answer::not_found(),
    };
    (credential, answer)
}

fn with_user(auth: &Auth, f: impl FnOnce(u64, u64) -> Answer) -> Answer {
    match auth {
        Auth::User { user_id, app_id } => f(*user_id, *app_id),
        Auth::None => Answer::error(401, "Requires authentication"),
        // Guess: an installation token or App JWT on a user route.
        _ => Answer::not_accessible(),
    }
}

fn with_app(auth: &Auth, f: impl FnOnce(u64) -> Answer) -> Answer {
    match auth {
        Auth::App(id) => f(*id),
        Auth::None => Answer::error(401, "Requires authentication"),
        // Guess: GitHub's answer to an installation or user token on an App
        // route.
        Auth::Installation(_) | Auth::User { .. } => {
            Answer::error(401, "A JSON web token could not be decoded")
        }
    }
}

fn wrong_kind_for_installation(auth: &Auth) -> Answer {
    match auth {
        Auth::None => Answer::error(401, "Requires authentication"),
        // Guess: an App JWT on a repository route.
        _ => Answer::not_accessible(),
    }
}

fn with_installation(auth: &Auth, f: impl FnOnce(&str) -> Answer) -> Answer {
    match auth {
        Auth::Installation(t) => f(t),
        other => wrong_kind_for_installation(other),
    }
}

/// Runs `f` on a repository the token reaches with the permission;
/// 404 for one it does not reach, 403 without the permission.
fn in_repo(
    s: &Shared,
    token: &str,
    owner: &str,
    name: &str,
    perm: &str,
    level: Level,
    f: impl FnOnce(&World, &Repo) -> Answer,
) -> Answer {
    let w = s.world();
    let Some(t) = w.tokens.get(token) else {
        return Answer::bad_credentials();
    };
    let Some(repo) = w.repo(owner, name) else {
        return Answer::not_found();
    };
    if !w.token_repos(t).contains(&repo.id) {
        return Answer::not_found();
    }
    if !grants(&t.permissions, perm, level) {
        return Answer::not_accessible();
    }
    f(&w, repo)
}

fn app_json(s: &Shared, w: &World, app_id: u64) -> Value {
    let app = w.apps.iter().find(|a| a.id == app_id).expect("app exists");
    json!({
        "id": app.id,
        "slug": app.slug,
        "client_id": app.client_id,
        "node_id": format!("A_fake{}", app.id),
        "name": app.slug,
        "owner": {"login": "nanode-fake", "id": 1, "type": "Organization"},
        "html_url": format!("{}apps/{}", s.git_url, app.slug),
        "permissions": {},
        "events": [],
        "installations_count": w.installations.iter().filter(|i| i.app_id == app.id).count(),
    })
}

fn get_app(s: &Shared, app_id: u64) -> Answer {
    let w = s.world();
    Answer::json(200, app_json(s, &w, app_id))
}

pub(crate) fn installation_json(s: &Shared, w: &World, i: &super::Installation) -> Value {
    let slug = w
        .apps
        .iter()
        .find(|a| a.id == i.app_id)
        .map(|a| a.slug.clone())
        .unwrap_or_default();
    json!({
        "id": i.id,
        "account": {"login": i.account, "id": account_id(&i.account), "type": "Organization"},
        "app_id": i.app_id,
        "app_slug": slug,
        "target_type": "Organization",
        "target_id": account_id(&i.account),
        "repository_selection": if i.repos.is_some() { "selected" } else { "all" },
        "permissions": i.permissions,
        "events": [],
        "access_tokens_url": format!("{}app/installations/{}/access_tokens", s.api_url, i.id),
        "repositories_url": format!("{}installation/repositories", s.api_url),
        "html_url": format!("{}organizations/{}/settings/installations/{}", s.git_url, i.account, i.id),
        "created_at": i.created_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "updated_at": i.created_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "suspended_at": null,
        "suspended_by": null,
    })
}

/// A stable small number for an account login.
fn account_id(login: &str) -> u64 {
    login
        .to_ascii_lowercase()
        .bytes()
        .fold(7u64, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(b)))
        % 1_000_000
}

fn list_installations(s: &Shared, app_id: u64) -> Answer {
    let w = s.world();
    let list: Vec<Value> = w
        .installations
        .iter()
        .filter(|i| i.app_id == app_id)
        .map(|i| installation_json(s, &w, i))
        .collect();
    Answer::json(200, Value::Array(list))
}

fn get_installation(s: &Shared, app_id: u64, id: &str) -> Answer {
    let w = s.world();
    match w
        .installations
        .iter()
        .find(|i| i.app_id == app_id && i.id.to_string() == *id)
    {
        Some(i) => Answer::json(200, installation_json(s, &w, i)),
        None => Answer::not_found(),
    }
}

fn repo_installation(s: &Shared, app_id: u64, owner: &str, name: &str) -> Answer {
    let w = s.world();
    let Some(repo) = w.repo(owner, name) else {
        return Answer::not_found();
    };
    match w
        .installations
        .iter()
        .find(|i| i.app_id == app_id && w.installation_repos(i).contains(&repo.id))
    {
        Some(i) => Answer::json(200, installation_json(s, &w, i)),
        None => Answer::not_found(),
    }
}

fn parse_object(body: &Bytes) -> Result<Map<String, Value>, Answer> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(Map::new());
    }
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(o)) => Ok(o),
        _ => Err(Answer::error(400, "Problems parsing JSON")),
    }
}

fn create_token(s: &Shared, app_id: u64, id: &str, body: &Bytes) -> Answer {
    let params = match parse_object(body) {
        Ok(p) => p,
        Err(a) => return a,
    };
    let mut w = s.world();
    let Some(inst) = w
        .installations
        .iter()
        .find(|i| i.app_id == app_id && i.id.to_string() == *id)
    else {
        return Answer::not_found();
    };
    let inst_id = inst.id;
    let reach = w.installation_repos(inst);
    let inst_perms = inst.permissions.clone();
    let inst_selected = inst.repos.is_some();
    let account = inst.account.clone();
    let not_accessible_repo = || {
        Answer::error(
            422,
            "There is at least one repository that does not exist or is not accessible to the parent installation.",
        )
    };
    let mut chosen: Option<Vec<u64>> = None;
    if let Some(names) = params.get("repositories") {
        let Some(names) = names.as_array() else {
            return Answer::error(
                422,
                "Invalid request.\n\nFor 'properties/repositories', is not an array.",
            );
        };
        let mut ids = Vec::new();
        for n in names {
            let Some(r) = n.as_str().and_then(|n| w.repo(&account, n)) else {
                return not_accessible_repo();
            };
            if !reach.contains(&r.id) {
                return not_accessible_repo();
            }
            ids.push(r.id);
        }
        chosen = Some(ids);
    }
    if let Some(ids) = params.get("repository_ids") {
        let Some(ids) = ids.as_array() else {
            return Answer::error(
                422,
                "Invalid request.\n\nFor 'properties/repository_ids', is not an array.",
            );
        };
        let mut list = chosen.take().unwrap_or_default();
        for id in ids {
            match id.as_u64() {
                Some(id) if reach.contains(&id) => list.push(id),
                _ => return not_accessible_repo(),
            }
        }
        chosen = Some(list);
    }
    if chosen.as_ref().is_some_and(|c| c.len() > 500) {
        return Answer::error(422, "Too many repositories requested; the limit is 500.");
    }
    let permissions = match params.get("permissions") {
        None => inst_perms.clone(),
        Some(Value::Object(p)) => {
            let mut out = BTreeMap::new();
            for (name, level) in p {
                let level_str = level.as_str().unwrap_or_default();
                let ok = KNOWN_PERMISSIONS.contains(&name.as_str())
                    && super::Level::parse(level_str).is_some_and(|l| grants(&inst_perms, name, l));
                if !ok {
                    // Guess: the wording.
                    return Answer::error(
                        422,
                        "The permissions requested are not granted to this installation.",
                    );
                }
                out.insert(name.clone(), level_str.to_owned());
            }
            out
        }
        Some(_) => {
            return Answer::error(
                422,
                "Invalid request.\n\nFor 'properties/permissions', is not an object.",
            );
        }
    };
    let token = new_token(app_id);
    let ttl = chrono::Duration::from_std(s.cfg.token_ttl).unwrap_or(chrono::Duration::hours(1));
    let expires_at = Utc::now() + ttl;
    let repos_json: Option<Vec<Value>> = chosen.as_ref().map(|ids| {
        ids.iter()
            .filter_map(|id| w.repos.iter().find(|r| r.id == *id))
            .map(|r| repo_json(s, &w, r))
            .collect()
    });
    w.tokens.insert(
        token.clone(),
        Token {
            installation_id: inst_id,
            repos: chosen.clone(),
            permissions: permissions.clone(),
            expires_at,
        },
    );
    let mut out = json!({
        "token": token,
        "expires_at": expires_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "permissions": permissions,
        "repository_selection": if chosen.is_some() || inst_selected { "selected" } else { "all" },
    });
    if let Some(r) = repos_json {
        out["repositories"] = Value::Array(r);
    }
    Answer::json(201, out)
}

pub(crate) fn repo_json(s: &Shared, _w: &World, r: &Repo) -> Value {
    let full = format!("{}/{}", r.owner, r.name);
    json!({
        "id": r.id,
        "node_id": format!("R_fake{}", r.id),
        "name": r.name,
        "full_name": full,
        "private": true,
        "visibility": "private",
        "owner": {"login": r.owner, "id": account_id(&r.owner), "type": "Organization"},
        "html_url": format!("{}{full}", s.git_url),
        "description": null,
        "fork": false,
        "url": format!("{}repos/{full}", s.api_url),
        "pulls_url": format!("{}repos/{full}/pulls{{/number}}", s.api_url),
        "clone_url": format!("{}{full}.git", s.git_url),
        "default_branch": r.default_branch,
        "archived": false,
        "disabled": false,
    })
}

fn list_installation_repos(s: &Shared, token: &str, q: &BTreeMap<String, String>) -> Answer {
    let w = s.world();
    let Some(t) = w.tokens.get(token) else {
        return Answer::bad_credentials();
    };
    let ids = w.token_repos(t);
    let all: Vec<Value> = w
        .repos
        .iter()
        .filter(|r| ids.contains(&r.id))
        .map(|r| repo_json(s, &w, r))
        .collect();
    let selected = t.repos.is_some()
        || w.installations
            .iter()
            .find(|i| i.id == t.installation_id)
            .is_some_and(|i| i.repos.is_some());
    let total = all.len();
    let page = paginate(all, q);
    Answer::json(
        200,
        json!({
            "total_count": total,
            "repository_selection": if selected { "selected" } else { "all" },
            "repositories": page,
        }),
    )
}

pub(crate) fn paginate(items: Vec<Value>, q: &BTreeMap<String, String>) -> Vec<Value> {
    let per_page = q
        .get("per_page")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(30)
        .clamp(1, 100);
    let page = q
        .get("page")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(1)
        .max(1);
    items
        .into_iter()
        .skip((page - 1) * per_page)
        .take(per_page)
        .collect()
}

pub(crate) fn pull_html_url(s: &Shared, r: &Repo, number: u64) -> String {
    format!("{}{}/{}/pull/{number}", s.git_url, r.owner, r.name)
}

/// The sha of a branch, read from the bare repository.
fn branch_sha(s: &Shared, path: &std::path::Path, branch: &str) -> Option<String> {
    run_git(
        &s.cfg.git_bin,
        path,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}^{{commit}}"),
        ],
        &[],
        None,
    )
    .ok()
    .filter(|x| !x.is_empty())
}

pub(crate) fn pull_json(s: &Shared, w: &World, r: &Repo, p: &Pull) -> Value {
    let full = format!("{}/{}", r.owner, r.name);
    let head_sha = branch_sha(s, &r.path, &p.head_ref).unwrap_or_else(|| p.head_sha.clone());
    let base_sha = branch_sha(s, &r.path, &p.base_ref).unwrap_or_default();
    let repo = repo_json(s, w, r);
    let user = json!({"login": p.user, "id": 1, "type": "Bot"});
    let owner_user = json!({"login": r.owner, "id": account_id(&r.owner), "type": "Organization"});
    json!({
        "url": format!("{}repos/{full}/pulls/{}", s.api_url, p.number),
        "id": p.id,
        "node_id": format!("PR_fake{}", p.id),
        "html_url": pull_html_url(s, r, p.number),
        "number": p.number,
        "state": p.state,
        "locked": false,
        "title": p.title,
        "user": user,
        "body": p.body,
        "created_at": p.created_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "updated_at": p.created_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "closed_at": null,
        "merged_at": null,
        "draft": p.draft,
        "merged": false,
        "head": {"label": format!("{}:{}", r.owner, p.head_ref), "ref": p.head_ref, "sha": head_sha, "user": owner_user, "repo": repo},
        "base": {"label": format!("{}:{}", r.owner, p.base_ref), "ref": p.base_ref, "sha": base_sha, "user": owner_user, "repo": repo},
    })
}

fn list_pulls(s: &Shared, w: &World, r: &Repo, q: &BTreeMap<String, String>) -> Answer {
    let state = q.get("state").map_or("open", String::as_str);
    if !matches!(state, "open" | "closed" | "all") {
        // Guess: GitHub validates the enum.
        return Answer::validation(
            json!([{"resource": "PullRequest", "field": "state", "code": "invalid"}]),
            DOCS_URL,
        );
    }
    // `head` must be `owner:branch`; GitHub ignores it otherwise (guess).
    let head = q.get("head").and_then(|h| h.split_once(':'));
    let mut list: Vec<&Pull> = w
        .pulls
        .iter()
        .filter(|p| p.repo_id == r.id)
        .filter(|p| state == "all" || p.state == state)
        .filter(|p| head.is_none_or(|(o, b)| o.eq_ignore_ascii_case(&r.owner) && p.head_ref == b))
        .filter(|p| q.get("base").is_none_or(|b| &p.base_ref == b))
        .collect();
    let ascending = q.get("direction").is_some_and(|d| d == "asc");
    list.sort_by_key(|p| p.number);
    if !ascending {
        list.reverse();
    }
    let items = list.into_iter().map(|p| pull_json(s, w, r, p)).collect();
    Answer::json(200, Value::Array(paginate(items, q)))
}

async fn create_pull(s: &Arc<Shared>, token: &str, owner: &str, name: &str, body: &Bytes) -> Answer {
    // Access first, as for every repository route.
    let checked = {
        let w = s.world();
        match w.tokens.get(token) {
            None => Err(Answer::bad_credentials()),
            Some(t) => match w.repo(owner, name) {
                Some(r) if w.token_repos(t).contains(&r.id) => {
                    if grants(&t.permissions, "pull_requests", Level::Write) {
                        let slug = w
                            .installations
                            .iter()
                            .find(|i| i.id == t.installation_id)
                            .and_then(|i| w.apps.iter().find(|a| a.id == i.app_id))
                            .map(|a| a.slug.clone())
                            .unwrap_or_default();
                        Ok((r.id, r.owner.clone(), r.path.clone(), slug))
                    } else {
                        Err(Answer::not_accessible())
                    }
                }
                _ => Err(Answer::not_found()),
            },
        }
    };
    let (repo_id, repo_owner, path, slug) = match checked {
        Ok(x) => x,
        Err(a) => return a,
    };
    let params = match parse_object(body) {
        Ok(p) => p,
        Err(a) => return a,
    };
    let field = |n: &str| params.get(n).and_then(Value::as_str).map(str::to_owned);
    let missing: Vec<Value> = ["title", "head", "base"]
        .iter()
        .filter(|f| {
            field(f).is_none_or(|v| v.is_empty()) && !(**f == "title" && params.contains_key("issue"))
        })
        .map(|f| json!({"resource": "PullRequest", "code": "missing_field", "field": f}))
        .collect();
    if !missing.is_empty() {
        return Answer::validation(Value::Array(missing), PULLS_DOCS);
    }
    let (title, head, base) = (
        field("title").unwrap_or_default(),
        field("head").unwrap_or_default(),
        field("base").unwrap_or_default(),
    );
    let head_branch = match head.split_once(':') {
        Some((o, b)) if o.eq_ignore_ascii_case(&repo_owner) => b.to_owned(),
        Some(_) => {
            return Answer::validation(
                json!([{"resource": "PullRequest", "field": "head", "code": "invalid"}]),
                PULLS_DOCS,
            );
        }
        None => head.clone(),
    };
    let shas = {
        let s2 = s.clone();
        let (path, hb, base) = (path.clone(), head_branch.clone(), base.clone());
        tokio::task::spawn_blocking(move || {
            let h = branch_sha(&s2, &path, &hb);
            let b = branch_sha(&s2, &path, &base);
            let ahead = match (&h, &b) {
                (Some(h), Some(b)) => run_git(
                    &s2.cfg.git_bin,
                    &path,
                    &["rev-list", "--count", &format!("{b}..{h}")],
                    &[],
                    None,
                )
                .ok()
                .and_then(|c| c.parse::<u64>().ok())
                .unwrap_or(0),
                _ => 0,
            };
            (h, b, ahead)
        })
        .await
        .unwrap_or((None, None, 0))
    };
    let (Some(head_sha), base_sha, ahead) = shas else {
        return Answer::validation(
            json!([{"resource": "PullRequest", "field": "head", "code": "invalid"}]),
            PULLS_DOCS,
        );
    };
    if base_sha.is_none() {
        return Answer::validation(
            json!([{"resource": "PullRequest", "field": "base", "code": "invalid"}]),
            PULLS_DOCS,
        );
    }
    let mut w = s.world();
    if w.pulls
        .iter()
        .any(|p| p.repo_id == repo_id && p.state == "open" && p.head_ref == head_branch && p.base_ref == base)
    {
        return Answer::validation(
            json!([{"resource": "PullRequest", "code": "custom", "message": format!("A pull request already exists for {repo_owner}:{head_branch}.")}]),
            PULLS_DOCS,
        );
    }
    if head_branch == base || ahead == 0 {
        return Answer::validation(
            json!([{"resource": "PullRequest", "code": "custom", "message": format!("No commits between {base} and {head_branch}")}]),
            PULLS_DOCS,
        );
    }
    let number = w
        .pulls
        .iter()
        .filter(|p| p.repo_id == repo_id)
        .map(|p| p.number)
        .max()
        .unwrap_or(0)
        + 1;
    let id = w.next();
    w.pulls.push(Pull {
        repo_id,
        number,
        id,
        state: "open".to_owned(),
        title,
        body: field("body"),
        head_ref: head_branch,
        base_ref: base,
        head_sha,
        draft: params.get("draft").and_then(Value::as_bool).unwrap_or(false),
        user: format!("{slug}[bot]"),
        created_at: Utc::now(),
    });
    let repo = w.repos.iter().find(|r| r.id == repo_id).expect("repo exists");
    let pull = w.pulls.last().expect("just pushed");
    let mut a = Answer::json(201, pull_json(s, &w, repo, pull));
    a.headers.push((
        "location",
        format!("{}repos/{}/{}/pulls/{number}", s.api_url, repo.owner, repo.name),
    ));
    a
}
