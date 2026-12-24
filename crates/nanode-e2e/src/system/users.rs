//! The system's users: making one, and connecting a user's GitHub account and
//! model key as a person does.

use anyhow::Context as _;
use nanode_fakes::github::UserInfo;
use nanode_fakes::supabase_auth::TokenSpec;
use uuid::Uuid;

use super::System;

/// A user known to the fake Supabase Auth.
#[derive(Debug, Clone)]
pub struct TestUser {
    /// Their id (`sub`).
    pub id: Uuid,
    /// Their email.
    pub email: String,
    /// Their password.
    pub password: String,
}

impl System {
    /// Creates another user in the fake Supabase Auth.
    pub fn create_user(&self) -> TestUser {
        let password = format!("pw-{}", Uuid::new_v4().simple());
        let email = format!("user-{}@example.test", &Uuid::new_v4().simple().to_string()[..8]);
        let created = self.auth.create_user(&email, &password);
        TestUser {
            id: created.id.parse().unwrap_or_default(),
            email,
            password,
        }
    }

    /// Connects the fake Anthropic's key as `user`'s own, the way a person
    /// does in Settings, on the provider's page (client-protocol.md, Model accounts): the
    /// operator holds no model key (decision 0033), so a user runs no model
    /// without one.
    pub async fn connect_model_key(&self, user: &TestUser) -> anyhow::Result<()> {
        let http = reqwest::Client::builder()
            .no_proxy()
            .build()
            .context("building an HTTP client")?;
        let answer = http
            .put(format!("{}/v1/model-accounts/anthropic/api-key", self.url()))
            .bearer_auth(self.access_token(user))
            .json(&serde_json::json!({ "key": self.anthropic.api_key() }))
            .send()
            .await
            .context("putting the key")?;
        anyhow::ensure!(answer.status() == 200, "the key answered {}", answer.status());
        Ok(())
    }

    /// Links `user`'s GitHub account, `github_user`, the way a person does
    /// in a browser (client-protocol.md, "Linking GitHub"): `install-url`,
    /// the fake GitHub's install page signed in as `github_user`, the
    /// callback page, and its confirm button. Without the link the user may
    /// not use `acme/web`.
    pub async fn link_github(&self, user: &TestUser, github_user: &UserInfo) -> anyhow::Result<()> {
        let browser = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("building the browser's HTTP client")?;
        let answer = browser
            .get(format!("{}/v1/github/install-url", self.url()))
            .bearer_auth(self.access_token(user))
            .send()
            .await
            .context("asking for the install URL")?;
        anyhow::ensure!(answer.status() == 200, "install-url answered {}", answer.status());
        let urls: serde_json::Value = answer.json().await.context("reading install-url")?;
        let install = urls["url"].as_str().context("install-url has a url")?;
        let code = self.link_code_from(install, github_user).await?;

        let done = browser
            .post(format!("{}/v1/github/link", self.url()))
            .bearer_auth(self.access_token(user))
            .json(&serde_json::json!({ "code": code }))
            .send()
            .await
            .context("sending the link code")?;
        let status = done.status();
        let body = done.text().await.unwrap_or_default();
        anyhow::ensure!(status == 204, "POST /v1/github/link answered {status}: {body}");
        Ok(())
    }

    /// The browser's part of linking, as `github_user` signed in to the
    /// fake GitHub: opens `install_url` (from `install-url`), follows GitHub
    /// back to the callback and returns the link code its page shows.
    pub async fn link_code_from(&self, install_url: &str, github_user: &UserInfo) -> anyhow::Result<String> {
        let browser = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("building the browser's HTTP client")?;
        let page = browser
            .get(install_url)
            .header("cookie", github_user.cookie())
            .send()
            .await
            .context("opening the install page")?;
        anyhow::ensure!(
            page.status() == 302,
            "the install page answered {}",
            page.status()
        );
        let callback = page
            .headers()
            .get("location")
            .and_then(|l| l.to_str().ok())
            .context("the install page sends the browser on")?
            .to_owned();

        let page = browser
            .get(&callback)
            .send()
            .await
            .context("opening the callback page")?;
        let status = page.status();
        let body = page.text().await.context("reading the callback page")?;
        anyhow::ensure!(status == 200, "the callback page answered {status}: {body}");
        let lower = body.to_ascii_lowercase();
        anyhow::ensure!(
            !lower.contains("<form") && !lower.contains("<button"),
            "nothing on the linking page can finish the link: {body}"
        );
        link_code(&body)
            .map(str::to_owned)
            .context("the linking page shows a link code")
    }

    /// A fresh access token for `user`, as Supabase Auth would issue one.
    pub fn access_token(&self, user: &TestUser) -> String {
        let known = self
            .auth
            .user(&user.email)
            .expect("the user is known to the fake");
        self.auth.mint(&TokenSpec::for_user(&known))
    }
}

/// The value of the linking page's confirm button
/// (`name="confirm" value="…"`).
/// The text of `<code id="link-code">…</code>` on the linking page: 43
/// base64url characters, which HTML escaping leaves alone.
fn link_code(page: &str) -> Option<&str> {
    const MARK: &str = "<code id=\"link-code\">";
    let rest = &page[page.find(MARK)? + MARK.len()..];
    let code = rest.get(..rest.find("</code>")?)?;
    (code.len() == 43
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
    .then_some(code)
}
