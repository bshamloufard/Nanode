//! Linking GitHub, the check at use and the webhook route, against real
//! Postgres and the fake GitHub (p6-github.md). The control plane uses its
//! real GitHub client here.

mod common;

use std::time::Duration;

use common::github_app::*;
use common::{DaemonConn, TestApp, capture_log_of};
use nanode_control::seams::PushedBranch;
use nanode_fakes::github::{FakeGitHub, FakeGitHubConfig, signature_256};
use serde_json::{Value, json};
use uuid::Uuid;

async fn linked_repos(app: &TestApp, user: Uuid) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT full_name FROM github_installation_repos WHERE user_id = $1 ORDER BY full_name",
    )
    .bind(user)
    .fetch_all(&app.db.pool)
    .await
    .unwrap()
}

// ---- Linking --------------------------------------------------------------

#[tokio::test]
async fn linking_links_exactly_the_pushable_repositories_once_the_client_sends_the_code() {
    let db = need_db!();
    // Every level of everything: more text only makes the check that no
    // secret was logged stricter.
    let logs = capture_log_of("trace");
    let gh = Gh::start(db).await;
    // The user can push to acme/web, only read acme/api, and has no role
    // on other/site, whose installation they therefore cannot reach.
    let octo = gh.octo("octo");
    let (_, token) = gh.app.user().await;
    let user = gh.app.user_of(&token).await;

    let (state, to) = gh.start_link(&token, &octo).await;
    let code = url::Url::parse(&to)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1
        .into_owned();
    let page = gh.callback(&to).await;
    assert_eq!(page.status, 200, "{}", page.body);
    page.assert_safe();
    assert!(page.body.contains("octo"));
    assert!(page.body.contains("acme/web"));
    assert!(!page.body.contains("acme/api"), "read-only is left out");
    assert!(!page.body.contains("other/site"));
    // The page shows a code and the warning, and nothing on it links:
    // without NANODE_APP_LINK_URL, no form, button or link either.
    page.assert_no_form();
    assert!(!page.body.contains("<a "), "{}", page.body);
    assert!(
        page.body
            .contains("only in your own Nanode app or command line, and never give it to anyone"),
        "{}",
        page.body
    );
    let link_code = page.link_code();
    assert!(link_code.len() >= 40, "{link_code}");
    // Nothing is linked before the client sends the code.
    assert!(gh.app.core.store.github_link(user).await.unwrap().is_none());
    assert!(linked_repos(&gh.app, user).await.is_empty());

    let (s, body) = gh.post_link(&token, &link_code).await;
    assert_eq!(s, 204, "{body}");
    let link = gh
        .app
        .core
        .store
        .github_link(user)
        .await
        .unwrap()
        .expect("linked");
    assert_eq!(link.github_login, "octo");
    assert_eq!(link.github_user_id, i64::try_from(octo.id).unwrap());
    assert_eq!(linked_repos(&gh.app, user).await, ["acme/web"]);

    // repos: the user's linked repositories, read from GitHub.
    let (s, repos) = gh.app.get(&token, "/v1/github/repos").await;
    assert_eq!(s, 200, "{repos}");
    assert_eq!(repos["github_login"], "octo");
    assert_eq!(repos["installations"].as_array().unwrap().len(), 1);
    assert_eq!(repos["installations"][0]["installation_id"], gh.acme);
    assert_eq!(
        repos["installations"][0]["repos"],
        json!([{ "owner": "acme", "name": "web", "default_branch": "main" }])
    );
    // And nobody else's.
    let (_, stranger) = gh.app.user().await;
    let (s, theirs) = gh.app.get(&stranger, "/v1/github/repos").await;
    assert_eq!(s, 200);
    assert_eq!(theirs["installations"], json!([]));

    // The check at use: only the linked repository.
    assert_eq!(gh.new_thread(&token, "acme", "web").await.0, 201);
    let (s, body) = gh.new_thread(&token, "acme", "api").await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (400, Some("repo_not_accessible"))
    );
    let (s, body) = gh.new_thread(&token, "other", "site").await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (400, Some("repo_not_accessible"))
    );
    let (s, _) = gh.new_thread(&stranger, "acme", "web").await;
    assert_eq!(s, 400);

    // No token, code, state or link code was logged.
    let text = logs.text();
    assert!(text.contains("github linking: linked"), "the log was captured");
    let mut secrets = vec![state, code, link_code, gh.info.client_secret.clone()];
    secrets.extend(gh.fake.issued_user_tokens());
    secrets.extend(gh.fake.issued_tokens());
    for s in secrets {
        assert!(!text.contains(&s), "the log holds a secret value");
    }
    gh.fake.shutdown().await;
}

#[tokio::test]
async fn refused_callbacks_and_link_codes_link_nothing() {
    let db = need_db!();
    let gh = Gh::start(db).await;
    let octo = gh.octo("octo");
    let (_, token) = gh.app.user().await;
    let user = gh.app.user_of(&token).await;
    let cb = |q: &str| gh.app.url(&format!("/v1/github/callback?{q}"));

    // URL parameters alone, and an unknown state.
    let page = gh
        .callback(&cb(&format!("installation_id={}&setup_action=install", gh.acme)))
        .await;
    assert!(page.is_failure());
    page.assert_safe();
    let (_, to) = gh.start_link(&token, &octo).await;
    let code = url::Url::parse(&to)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1
        .into_owned();
    assert!(
        gh.callback(&cb(&format!("code={code}&state=unknown")))
            .await
            .is_failure()
    );
    // A used state: the first callback uses it.
    assert_eq!(gh.callback(&to).await.status, 200);
    assert!(gh.callback(&to).await.is_failure());

    // An expired state.
    let (_, to) = gh.start_link(&token, &octo).await;
    sqlx::query("UPDATE github_link_attempts SET expires_at = now() - interval '1 second'")
        .execute(&gh.app.db.pool)
        .await
        .unwrap();
    assert!(gh.callback(&to).await.is_failure());

    // A code GitHub refuses.
    let (state, _) = gh.start_link(&token, &octo).await;
    assert!(
        gh.callback(&cb(&format!("code=nope&state={state}")))
            .await
            .is_failure()
    );

    // The old browser route is gone.
    let r = gh
        .browser
        .post(gh.app.url("/v1/github/callback/confirm"))
        .header("content-type", "application/x-www-form-urlencoded")
        .body("confirm=x")
        .send()
        .await
        .unwrap();
    assert!(r.status().is_client_error(), "{}", r.status());

    // Link codes: unknown, expired, used; each the same 400.
    let refused = |(s, body): (u16, Value)| {
        assert_eq!(s, 400, "{body}");
        assert_eq!(body["error"]["code"], "invalid_request", "{body}");
        body["error"]["message"].as_str().unwrap().to_owned()
    };
    let unknown = refused(gh.post_link(&token, "unknown").await);
    refused(gh.post_link(&token, "").await);
    let (s, _) = gh
        .app
        .post(&token, "/v1/github/link", json!({ "code": "a".repeat(10_000) }))
        .await;
    assert_eq!(s, 400);
    let (_, to) = gh.start_link(&token, &octo).await;
    let expired = gh.callback(&to).await.link_code();
    sqlx::query("UPDATE github_link_attempts SET expires_at = now() - interval '1 second'")
        .execute(&gh.app.db.pool)
        .await
        .unwrap();
    assert_eq!(refused(gh.post_link(&token, &expired).await), unknown);
    assert!(gh.app.core.store.github_link(user).await.unwrap().is_none());
    // Without a token, 401.
    let r = gh
        .browser
        .post(gh.app.url("/v1/github/link"))
        .json(&json!({ "code": expired }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);

    // Two posts at once link once; the code is then used.
    let (_, to) = gh.start_link(&token, &octo).await;
    let value = gh.callback(&to).await.link_code();
    let (a, b) = tokio::join!(gh.post_link(&token, &value), gh.post_link(&token, &value));
    let mut statuses = [a.0, b.0];
    statuses.sort_unstable();
    assert_eq!(statuses, [204, 400]);
    assert_eq!(refused(gh.post_link(&token, &value).await), unknown, "used");
    assert_eq!(linked_repos(&gh.app, user).await, ["acme/web"]);
    let links: i64 = sqlx::query_scalar("SELECT count(*) FROM github_links WHERE user_id = $1")
        .bind(user)
        .fetch_one(&gh.app.db.pool)
        .await
        .unwrap();
    assert_eq!(links, 1);
    gh.fake.shutdown().await;
}

#[tokio::test]
async fn a_link_sent_to_someone_else_gives_a_code_their_client_cannot_use() {
    let db = need_db!();
    let gh = Gh::start(db).await;
    // The attacker asks for the install URL as themselves and sends it to
    // the victim, who opens it signed in to GitHub as themselves.
    let (_, attacker) = gh.app.user().await;
    let attacker_id = gh.app.user_of(&attacker).await;
    let (_, victim) = gh.app.user().await;
    let victim_id = gh.app.user_of(&victim).await;
    let victims_github = gh.octo("octo");
    let (_, to) = gh.start_link(&attacker, &victims_github).await;
    let page = gh.callback(&to).await;
    assert_eq!(page.status, 200, "{}", page.body);
    // Clicking anything on the page links nothing: there is nothing to click.
    page.assert_no_form();
    let code = page.link_code();
    for user in [attacker_id, victim_id] {
        assert!(gh.app.core.store.github_link(user).await.unwrap().is_none());
    }

    // The victim's own client is refused exactly as for an unknown code.
    let (s, body) = gh.post_link(&victim, &code).await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (400, Some("invalid_request"))
    );
    let (_, unknown) = gh.post_link(&victim, "unknown").await;
    assert_eq!(body["error"]["message"], unknown["error"]["message"]);
    for user in [attacker_id, victim_id] {
        assert!(gh.app.core.store.github_link(user).await.unwrap().is_none());
        assert!(linked_repos(&gh.app, user).await.is_empty());
    }
    // That try did not use the code up: it still works, once, for the user
    // whose install URL it was (who, in this story, never sees the page).
    let (s, body) = gh.post_link(&attacker, &code).await;
    assert_eq!(s, 204, "{body}");
    assert_eq!(gh.post_link(&attacker, &code).await.0, 400);
    assert!(gh.app.core.store.github_link(victim_id).await.unwrap().is_none());
    gh.fake.shutdown().await;
}

#[tokio::test]
async fn with_an_app_link_url_the_page_links_to_the_app_with_the_code() {
    let db = need_db!();
    let gh = Gh::start_configured(
        db,
        |_| {},
        |c| c.app_link_url = Some("nanode-app://link?from=web".parse().unwrap()),
    )
    .await;
    let octo = gh.octo("octo");
    let (_, token) = gh.app.user().await;
    let (_, to) = gh.start_link(&token, &octo).await;
    let page = gh.callback(&to).await;
    assert_eq!(page.status, 200, "{}", page.body);
    page.assert_safe();
    page.assert_no_form();
    let code = page.link_code();
    assert!(
        page.body
            .contains(&format!("href=\"nanode-app://link?from=web&amp;code={code}\"")),
        "{}",
        page.body
    );
    // Opening it links nothing by itself; the app sends the code.
    let user = gh.app.user_of(&token).await;
    assert!(gh.app.core.store.github_link(user).await.unwrap().is_none());
    assert_eq!(gh.post_link(&token, &code).await.0, 204);
    gh.fake.shutdown().await;
}

#[tokio::test]
async fn linking_again_replaces_the_set_and_hostile_names_are_escaped() {
    let db = need_db!();
    let gh = Gh::start(db).await;
    let (_, token) = gh.app.user().await;
    let user = gh.app.user_of(&token).await;
    let first = gh.octo("octo");
    gh.link(&token, &first).await;
    let thread = gh.thread_on_web(&token).await;
    gh.watch(
        thread,
        "nanode/a",
        Some("1111111111111111111111111111111111111111"),
    )
    .await;

    // Another GitHub user, with a hostile login, who can push to acme/api
    // only, and a repository with a hostile name.
    gh.fake
        .create_repo("acme", "x\"><img src=y>", "main", &[("a", "b")])
        .unwrap();
    let evil = gh.fake.create_user("<b>evil</b>&\"'\u{202e}\u{200b}\u{2028}x");
    gh.fake.set_role("acme", "api", evil.id, Some("admin")).unwrap();
    gh.fake
        .set_role("acme", "x\"><img src=y>", evil.id, Some("admin"))
        .unwrap();
    let (_, to) = gh.start_link(&token, &evil).await;
    let page = gh.callback(&to).await;
    assert_eq!(page.status, 200, "{}", page.body);
    page.assert_safe();
    assert!(!page.body.contains("<b>evil"), "the login is escaped");
    // Format characters and line separators are dropped.
    assert!(
        page.body.contains("&lt;b&gt;evil&lt;/b&gt;&amp;&quot;&#39;x"),
        "{}",
        page.body
    );
    assert!(!page.body.contains("<img"), "{}", page.body);
    let (s, body) = gh.post_link(&token, &page.link_code()).await;
    assert_eq!(s, 204, "{body}");

    let link = gh.app.core.store.github_link(user).await.unwrap().unwrap();
    assert_eq!(link.github_user_id, i64::try_from(evil.id).unwrap());
    assert_eq!(linked_repos(&gh.app, user).await, ["acme/api"]);
    // acme/web left the set, and its watch with it.
    assert!(gh.watches(thread).await.is_empty());

    // Unlinking removes the link and the watches.
    gh.link(&token, &first).await;
    gh.watch(
        thread,
        "nanode/a",
        Some("1111111111111111111111111111111111111111"),
    )
    .await;
    let (s, _) = gh.app.delete(&token, "/v1/github/link").await;
    assert_eq!(s, 204);
    assert!(gh.app.core.store.github_link(user).await.unwrap().is_none());
    assert!(linked_repos(&gh.app, user).await.is_empty());
    assert!(gh.watches(thread).await.is_empty());
    gh.fake.shutdown().await;
}

// ---- The check at use -----------------------------------------------------

/// `pr.open` on `acme/web` from the daemon: the error code, empty when it
/// succeeded.
async fn pr_open(d: &mut DaemonConn, id: u64) -> String {
    let res = d
        .request_json(
            id,
            &format!("pr-{id}"),
            "pr.open",
            json!({ "repo": "acme/web", "head": "nanode/x", "base": "main", "title": "t", "body": "" }),
        )
        .await;
    res.error.map(|e| e.code.as_str().to_owned()).unwrap_or_default()
}

#[tokio::test]
async fn losing_push_on_github_is_refused_within_the_cache_time() {
    let db = need_db!();
    let mut gh = Gh::start(db).await;
    let octo = gh.octo("octo");
    let (_, token) = gh.app.user().await;
    gh.link(&token, &octo).await;
    let thread = gh.thread_on_web(&token).await;
    let (mut d, welcome) = gh.app.running_daemon(&token, thread).await;
    let git = welcome.git_token.expose().to_owned();
    assert_eq!(gh.git_refs(&git).await, (200, String::new()));

    // GitHub takes the push permission away.
    gh.fake.set_role("acme", "web", octo.id, Some("read")).unwrap();
    tokio::time::sleep(ACCESS_TTL + Duration::from_millis(100)).await;
    assert_eq!(gh.git_refs(&git).await, (403, "repo_not_accessible".to_owned()));
    assert_eq!(pr_open(&mut d, 1).await, "repo_not_accessible");
    let (s, _) = gh.new_thread(&token, "acme", "web").await;
    assert_eq!(s, 400);

    // Given back.
    gh.fake
        .set_role("acme", "web", octo.id, Some("maintain"))
        .unwrap();
    tokio::time::sleep(ACCESS_TTL + Duration::from_millis(100)).await;
    assert_eq!(gh.git_refs(&git).await.0, 200);

    // The login now belongs to another GitHub user, who may push: still
    // refused, the answer names someone else.
    assert!(gh.fake.rename_user(octo.id, "octo-renamed"));
    let usurper = gh.fake.create_user("octo");
    gh.fake
        .set_role("acme", "web", usurper.id, Some("admin"))
        .unwrap();
    tokio::time::sleep(ACCESS_TTL + Duration::from_millis(100)).await;
    assert_eq!(gh.git_refs(&git).await, (403, "repo_not_accessible".to_owned()));
    assert_eq!(pr_open(&mut d, 2).await, "repo_not_accessible");

    // GitHub down is github_error, not a pass.
    assert!(gh.fake.rename_user(usurper.id, "someone"));
    assert!(gh.fake.rename_user(octo.id, "octo"));
    // The control plane keeps pointing at the stopped one.
    let unused = FakeGitHub::start(FakeGitHubConfig::default()).await.unwrap();
    std::mem::replace(&mut gh.fake, unused).shutdown().await;
    tokio::time::sleep(ACCESS_TTL + Duration::from_millis(100)).await;
    let (s, body) = gh.new_thread(&token, "acme", "web").await;
    assert_eq!(
        (s, body["error"]["code"].as_str()),
        (502, Some("github_error")),
        "{body}"
    );
    assert_eq!(gh.git_refs(&git).await, (502, "github_error".to_owned()));
    gh.fake.shutdown().await;
}

#[tokio::test]
async fn githubs_refusal_is_kept_for_less_time_than_an_allowance() {
    assert_eq!(
        nanode_control::Tunables::default().github_refusal_ttl,
        Duration::from_secs(30)
    );
    let db = need_db!();
    let refusal = Duration::from_millis(300);
    let gh = Gh::start_with(db, |t| {
        t.github_access_ttl = Duration::from_secs(60);
        t.github_refusal_ttl = refusal;
    })
    .await;
    // An allowance is kept: a permission taken away is not seen at once.
    let octo = gh.octo("octo");
    let (_, token) = gh.app.user().await;
    gh.link(&token, &octo).await;
    assert_eq!(gh.new_thread(&token, "acme", "web").await.0, 201);
    gh.fake.set_role("acme", "web", octo.id, Some("read")).unwrap();
    tokio::time::sleep(refusal + Duration::from_millis(100)).await;
    assert_eq!(gh.new_thread(&token, "acme", "web").await.0, 201);

    // A refusal is kept for its shorter time.
    let other = gh.octo("hubot");
    let (_, token) = gh.app.user().await;
    gh.link(&token, &other).await;
    gh.fake.set_role("acme", "web", other.id, Some("read")).unwrap();
    assert_eq!(gh.new_thread(&token, "acme", "web").await.0, 400);
    gh.fake.set_role("acme", "web", other.id, Some("write")).unwrap();
    assert_eq!(gh.new_thread(&token, "acme", "web").await.0, 400, "kept");
    tokio::time::sleep(refusal + Duration::from_millis(100)).await;
    assert_eq!(gh.new_thread(&token, "acme", "web").await.0, 201);
    gh.fake.shutdown().await;
}

#[tokio::test]
async fn a_taken_thread_id_is_refused_before_github_is_asked() {
    let db = need_db!();
    let mut gh = Gh::start(db).await;
    let octo = gh.octo("octo");
    let (_, owner) = gh.app.user().await;
    let id = Uuid::new_v4();
    let (s, body) = gh.app.post(&owner, "/v1/threads", json!({ "id": id })).await;
    assert_eq!(s, 201, "{body}");
    let (_, token) = gh.app.user().await;
    gh.link(&token, &octo).await;
    // GitHub stops answering: asking it would be 502.
    let unused = FakeGitHub::start(FakeGitHubConfig::default()).await.unwrap();
    std::mem::replace(&mut gh.fake, unused).shutdown().await;
    let create = json!({ "id": id, "repo": { "provider": "github", "owner": "acme", "name": "web" } });
    let (_, body) = gh.app.post(&token, "/v1/threads", create.clone()).await;
    assert_eq!(body["error"]["code"], "thread_id_taken", "{body}");
    // The owner repeating the id gets the thread, without GitHub either.
    let (s, body) = gh.app.post(&owner, "/v1/threads", create).await;
    assert_eq!((s, &body["id"]), (200, &json!(id)), "{body}");
    gh.fake.shutdown().await;
}

#[tokio::test]
async fn install_url_is_limited_per_user_and_minute() {
    let db = need_db!();
    let gh = Gh::start(db).await;
    let ask = |token: String| {
        let rb = gh
            .browser
            .get(gh.app.url("/v1/github/install-url"))
            .bearer_auth(token);
        async move {
            let r = rb.send().await.unwrap();
            let status = r.status().as_u16();
            let retry = r
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
            let body: Value = r.json().await.unwrap_or(Value::Null);
            (status, retry, body["error"]["code"].clone())
        }
    };
    let (_, token) = gh.app.user().await;
    for _ in 0..6 {
        assert_eq!(ask(token.clone()).await.0, 200);
    }
    let (s, retry, code) = ask(token.clone()).await;
    assert_eq!((s, code), (429, json!("rate_limited")));
    assert!(retry.is_some_and(|r| (1..=60).contains(&r)), "{retry:?}");
    // Per user.
    let (_, other) = gh.app.user().await;
    assert_eq!(ask(other).await.0, 200);
    gh.fake.shutdown().await;
}

// ---- Webhooks -------------------------------------------------------------

#[tokio::test]
async fn the_webhook_route_checks_signature_size_and_ids() {
    let db = need_db!();
    let gh = Gh::start(db).await;
    let ping = br#"{"zen":"Design for failure."}"#;

    assert_eq!(gh.deliver_signed("d-1", "ping", ping).await, (200, json!({})));
    // Bad, missing, SHA-1 only: 401, nothing written.
    let (s, body) = gh
        .deliver(
            "d-2",
            "ping",
            ping,
            &[("x-hub-signature-256", signature_256("wrong", ping))],
        )
        .await;
    assert_eq!((s, body["error"]["code"].as_str()), (401, Some("unauthorized")));
    assert_eq!(gh.deliver("d-3", "ping", ping, &[]).await.0, 401);
    let sha1 = (
        "x-hub-signature",
        "sha1=0123456789abcdef0123456789abcdef01234567".to_owned(),
    );
    assert_eq!(gh.deliver("d-4", "ping", ping, &[sha1]).await.0, 401);
    assert_eq!(gh.delivery_rows().await, 1);
    // Ids: missing or over-long is 400 once signed.
    let (s, _) = gh.deliver_signed(&"x".repeat(65), "ping", ping).await;
    assert_eq!(s, 400);
    let (s, _) = gh.deliver_signed("d-5", "", ping).await;
    assert_eq!(s, 400);

    // A body of 1 MiB is read; one byte more is 413.
    let mut big = br#"{"pad":""#.to_vec();
    big.resize(1024 * 1024 - 2, b'a');
    big.extend_from_slice(br#""}"#);
    assert_eq!(big.len(), 1024 * 1024);
    assert_eq!(gh.deliver_signed("d-6", "ping", &big).await.0, 200);
    big.insert(9, b'a');
    assert_eq!(gh.deliver_signed("d-7", "ping", &big).await.0, 413);
    assert_eq!(gh.delivery_rows().await, 2);

    // A delivery sent again acts once; and the fake's own deliveries.
    assert_eq!(gh.deliver_signed("d-1", "ping", ping).await.0, 200);
    assert_eq!(gh.delivery_rows().await, 2);
    let sent = gh
        .fake
        .send_event(gh.info.id, "ping", &json!({"zen": "x"}))
        .await
        .unwrap();
    assert_eq!(sent.status(), Some(200));
    assert_eq!(gh.fake.redeliver(&sent.guid).await.unwrap().status(), Some(200));
    let bad = gh
        .fake
        .send_badly_signed(gh.info.id, "ping", &json!({"zen": "y"}))
        .await
        .unwrap();
    assert_eq!(bad.status(), Some(401));
    assert_eq!(gh.delivery_rows().await, 3);
    gh.fake.shutdown().await;
}

#[tokio::test]
async fn without_a_secret_the_webhook_route_is_404() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let r = app
        .http
        .post(app.url("/v1/webhooks/github"))
        .header("x-github-delivery", "d-1")
        .header("x-github-event", "ping")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
}

#[tokio::test]
async fn installations_and_repositories_removed_on_github_are_unlinked() {
    let db = need_db!();
    let gh = Gh::start(db).await;
    let octo = gh.octo("octo");
    gh.fake.set_role("acme", "api", octo.id, Some("write")).unwrap();
    let (_, token) = gh.app.user().await;
    let user = gh.app.user_of(&token).await;
    gh.link(&token, &octo).await;
    assert_eq!(linked_repos(&gh.app, user).await, ["acme/api", "acme/web"]);
    let thread = gh.thread_on_web(&token).await;
    let (_, welcome) = gh.app.running_daemon(&token, thread).await;
    let git = welcome.git_token.expose().to_owned();
    gh.watch(
        thread,
        "nanode/a",
        Some("1111111111111111111111111111111111111111"),
    )
    .await;
    // A watch on acme/api too.
    gh.app
        .core
        .store
        .record_pushed_branches(
            thread,
            "acme/api",
            &[PushedBranch {
                branch: "nanode/b".to_owned(),
                head_sha: Some("2222222222222222222222222222222222222222".to_owned()),
                old_sha: "0".repeat(40),
                new_sha: "2222222222222222222222222222222222222222".to_owned(),
                approval_id: None,
            }],
            chrono::Utc::now(),
        )
        .await
        .unwrap();

    let sent = gh
        .fake
        .remove_installation_repos(gh.acme, &["api"])
        .await
        .unwrap();
    assert_eq!(sent[0].status(), Some(200));
    assert_eq!(linked_repos(&gh.app, user).await, ["acme/web"]);
    let watches = gh.watches(thread).await;
    assert_eq!(watches.len(), 1);
    assert_eq!(watches[0].0, "acme/web");
    assert_eq!(gh.git_refs(&git).await.0, 200);

    let sent = gh.fake.delete_installation(gh.acme).await.unwrap();
    assert_eq!(sent[0].status(), Some(200));
    assert!(linked_repos(&gh.app, user).await.is_empty());
    assert!(gh.watches(thread).await.is_empty());
    // The thread keeps its history; its next git call is refused.
    assert_eq!(gh.git_refs(&git).await, (403, "repo_not_accessible".to_owned()));
    assert!(gh.app.core.store.thread(thread).await.unwrap().is_some());
    gh.fake.shutdown().await;
}

// ---- Deleting the user ----------------------------------------------------

#[tokio::test]
async fn deleting_the_user_removes_every_row_linking_made() {
    let db = need_db!();
    let gh = Gh::start(db).await;
    let octo = gh.octo("octo");
    let (_, token) = gh.app.user().await;
    let user = gh.app.user_of(&token).await;
    gh.link(&token, &octo).await;
    // An attempt left open, and a watch.
    let _ = gh.start_link(&token, &octo).await;
    let thread = gh.thread_on_web(&token).await;
    gh.watch(
        thread,
        "nanode/a",
        Some("1111111111111111111111111111111111111111"),
    )
    .await;
    let pool = &gh.app.db.pool;
    sqlx::query("DELETE FROM auth.users WHERE id = $1")
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
    for table in [
        "github_links",
        "github_installations",
        "github_installation_repos",
        "github_link_attempts",
    ] {
        let left: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {table} WHERE user_id = $1"
        )))
        .bind(user)
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(left, 0, "{table} kept rows of a deleted user");
    }
    // The thread is kept, `deleting`, until the reaper deletes it; its
    // watches go with it.
    assert_eq!(gh.app.state(thread).await, "deleting");
    gh.app.reaped(thread).await;
    let watches: i64 = sqlx::query_scalar("SELECT count(*) FROM thread_watches WHERE thread_id = $1")
        .bind(thread)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(watches, 0);
    gh.fake.shutdown().await;
}
