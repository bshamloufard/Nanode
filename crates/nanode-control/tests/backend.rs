//! What the proxies ask of the database, through `StoreBackend` against
//! real Postgres: push approvals, the token check, repository links.

mod common;

use chrono::Utc;
use common::{DEFAULT_INSTALLATION, DaemonConn, TestApp};
use nanode_control::backend::StoreBackend;
use nanode_control::seams::{GateError, ProxyBackend, RefUpdate, RepoAccess, RepoName};
use nanode_control::tokens::{Claims, TokenKind};
use nanode_proto::daemon::ControlToDaemon;
use serde_json::{Value, json};
use uuid::Uuid;

const OLD: &str = "1111111111111111111111111111111111111111";
const NEW: &str = "2222222222222222222222222222222222222222";

fn details(old: &str, new: &str) -> Value {
    json!({ "repo": "acme/web", "ref": "refs/heads/main", "old_sha": old, "new_sha": new })
}

/// Ask for a `push_default_branch` approval from the daemon; the result
/// or the error code.
async fn request(d: &mut DaemonConn, id: u64, details: Value) -> Result<Uuid, String> {
    d.send_raw(
        &json!({ "t": "req", "id": id, "key": format!("ap-{id}"), "method": "approval.request",
            "params": { "kind": "push_default_branch", "summary": "Push main", "details": details } })
        .to_string(),
    )
    .await;
    let res = d
        .until(|m| match m {
            ControlToDaemon::Res(r) if r.id == id => Some(r.clone()),
            _ => None,
        })
        .await;
    match (res.result, res.error) {
        (Some(r), _) => Ok(r["approval_id"].as_str().unwrap().parse().unwrap()),
        (None, Some(e)) => Err(e.code.as_str().to_owned()),
        (None, None) => Err("none".to_owned()),
    }
}

async fn decide(app: &TestApp, token: &str, thread: Uuid, approval: Uuid, decision: &str) {
    let (code, body) = app
        .post(
            token,
            &format!("/v1/threads/{thread}/approvals/{approval}"),
            json!({ "decision": decision }),
        )
        .await;
    assert_eq!(code, 204, "{body}");
}

fn update<'a>(repo: &'a str, old: &'a str, new: &'a str) -> RefUpdate<'a> {
    RefUpdate {
        repo,
        git_ref: "refs/heads/main",
        old_sha: old,
        new_sha: new,
    }
}

#[tokio::test]
async fn a_push_approval_authorises_exactly_its_update_once() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let backend = StoreBackend::new(app.core.clone());
    let (_, token) = app.user();
    let thread = app.thread_with_repo(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;

    // Details without the old commit, or for a tag, are refused.
    let bad = json!({ "repo": "acme/web", "ref": "refs/heads/main", "new_sha": NEW });
    assert_eq!(request(&mut d, 1, bad).await, Err("invalid_request".to_owned()));
    let tag = json!({ "repo": "acme/web", "ref": "refs/tags/v1", "old_sha": OLD, "new_sha": NEW });
    assert_eq!(request(&mut d, 2, tag).await, Err("invalid_request".to_owned()));

    let a = request(&mut d, 3, details(OLD, NEW)).await.unwrap();
    // Pending does not count.
    assert!(
        !backend
            .push_approved(thread, &update("acme/web", OLD, NEW))
            .await
            .unwrap()
    );
    decide(&app, &token, thread, a, "approved").await;

    // Another starting point, another commit, another thread: no.
    assert!(
        !backend
            .push_approved(thread, &update("acme/web", NEW, NEW))
            .await
            .unwrap()
    );
    assert!(
        !backend
            .push_approved(thread, &update("acme/web", OLD, OLD))
            .await
            .unwrap()
    );
    assert!(
        !backend
            .push_approved(Uuid::new_v4(), &update("acme/web", OLD, NEW))
            .await
            .unwrap()
    );
    // The repository compares without regard to case; then it is used.
    assert!(
        backend
            .push_approved(thread, &update("ACME/Web", OLD, NEW))
            .await
            .unwrap()
    );
    assert!(
        !backend
            .push_approved(thread, &update("acme/web", OLD, NEW))
            .await
            .unwrap()
    );
    let used: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar("SELECT used_at FROM approvals WHERE id = $1")
            .bind(a)
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
    assert!(used.is_some());

    // A denied approval never counts.
    let b = request(&mut d, 4, details(OLD, NEW)).await.unwrap();
    decide(&app, &token, thread, b, "denied").await;
    assert!(
        !backend
            .push_approved(thread, &update("acme/web", OLD, NEW))
            .await
            .unwrap()
    );

    // Two approvals of the same update authorise two pushes, no more.
    for id in [5, 6] {
        let c = request(&mut d, id, details(OLD, NEW)).await.unwrap();
        decide(&app, &token, thread, c, "approved").await;
    }
    let same = update("acme/web", OLD, NEW);
    let both = futures_util::future::join_all((0..4).map(|_| backend.push_approved(thread, &same))).await;
    let granted = both.into_iter().filter(|r| *r.as_ref().unwrap()).count();
    assert_eq!(granted, 2);
}

#[tokio::test]
async fn the_proxy_token_check_reads_the_thread() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let backend = StoreBackend::new(app.core.clone());
    let (_, token) = app.user();
    let user = app.user_of(&token).await;
    let thread = app.thread_with_repo(&token).await;
    let claims = |thread_id, user_id, generation| Claims {
        kind: TokenKind::Git,
        thread_id,
        user_id,
        generation,
        jti: Uuid::new_v4(),
        exp: Utc::now().timestamp() + 60,
    };

    // Not running yet.
    let generation = app.core.store.thread(thread).await.unwrap().unwrap().generation;
    assert_eq!(
        backend.authorize(&claims(thread, user, generation)).await,
        Err(GateError::ThreadNotRunning)
    );

    let (_d, _) = app.running_daemon(&token, thread).await;
    let generation = app.core.store.thread(thread).await.unwrap().unwrap().generation;
    let grant = backend
        .authorize(&claims(thread, user, generation))
        .await
        .unwrap();
    assert_eq!((grant.thread_id, grant.user_id), (thread, user));
    let repo = grant.repo.unwrap();
    assert_eq!((repo.owner.as_str(), repo.name.as_str()), ("acme", "web"));

    for bad in [
        claims(thread, user, generation - 1),
        claims(thread, Uuid::new_v4(), generation),
        claims(Uuid::new_v4(), user, generation),
    ] {
        assert_eq!(backend.authorize(&bad).await, Err(GateError::Unauthorized));
    }
}

#[tokio::test]
async fn a_linked_repository_is_its_users_alone() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let backend = StoreBackend::new(app.core.clone());
    let (_, a) = app.user();
    let (_, b) = app.user();
    app.link(&a, DEFAULT_INSTALLATION).await;
    let (ua, ub) = (app.user_of(&a).await, app.user_of(&b).await);
    let web = RepoName {
        owner: "acme".to_owned(),
        name: "web".to_owned(),
    };
    assert_eq!(
        backend.repo_access(ua, &web).await.unwrap(),
        RepoAccess::Allowed {
            installation_id: DEFAULT_INSTALLATION
        }
    );
    assert_eq!(backend.repo_access(ub, &web).await.unwrap(), RepoAccess::Refused);
    // GitHub now reports another installation for the repository.
    app.github.install("acme/web", Some(DEFAULT_INSTALLATION + 1));
    app.core.github_state.forget_all();
    assert_eq!(backend.repo_access(ua, &web).await.unwrap(), RepoAccess::Refused);
}
