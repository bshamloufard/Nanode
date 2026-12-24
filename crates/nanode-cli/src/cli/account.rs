//! The account: signing in, its settings and usage, and deleting it.

use std::io::Write as _;

use anyhow::{Context as _, bail};
use serde_json::{Value, json};
use uuid::Uuid;

use super::Ctx;
use crate::api::given;
use crate::config::Settings;
use crate::output::{json_line, line, usage_report};
use crate::session::Sessions;
use crate::tty;

/// Signs in with `password`, or `NANODE_PASSWORD`, or what the person types.
pub(super) async fn login(
    settings: &Settings,
    sessions: &mut Sessions,
    email: &str,
    password: Option<&str>,
    json: bool,
) -> anyhow::Result<()> {
    let password = match password {
        Some(p) => p.to_owned(),
        None => match std::env::var("NANODE_PASSWORD") {
            Ok(p) if !p.is_empty() => p,
            _ => prompt_password().await?,
        },
    };
    let session = sessions.login(email, &password).await?;
    let device = settings.device_id()?;
    if json {
        json_line(&json!({ "user_id": session.user_id, "email": session.email, "device_id": device }));
    } else {
        line(&format!("Signed in as {} ({})", session.email, session.user_id));
    }
    Ok(())
}

async fn prompt_password() -> anyhow::Result<String> {
    let password = tty::prompt_hidden("Password: ").await?;
    if password.is_empty() {
        bail!("no password given");
    }
    Ok(password)
}

/// `nanode settings`: shows all of them, or one, or changes one.
pub(super) async fn settings(
    ctx: &Ctx,
    action: Option<&str>,
    key: Option<String>,
    value: Option<String>,
) -> anyhow::Result<()> {
    match action {
        None | Some("get") => {
            let me = ctx.api.get_value("/v1/me", &[]).await?;
            let settings = &me["settings"];
            let shown = match &key {
                Some(k) => setting_at(settings, k).with_context(|| format!("no setting {k}"))?,
                None => settings,
            };
            ctx.print(shown, || match shown {
                Value::Object(map) => map
                    .iter()
                    .map(|(k, v)| format!("{k} = {v}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
                other => other.to_string(),
            })
        }
        Some("set") => {
            let (Some(key), Some(value)) = (key, value) else {
                bail!("usage: nanode settings set <key> <value>");
            };
            // Numbers and booleans as such; anything else as a string.
            let parsed: Value = serde_json::from_str(&value).unwrap_or(Value::String(value));
            let patch = match key.split_once('.') {
                Some((outer, inner)) => json!({ outer: { inner: parsed } }),
                None => json!({ key: parsed }),
            };
            let saved = ctx.api.patch_settings(&patch).await?;
            ctx.print(&saved, || "Saved.".to_owned())
        }
        Some(other) => bail!("unknown settings action {other:?}: use get or set"),
    }
}

fn setting_at<'a>(settings: &'a Value, key: &str) -> Option<&'a Value> {
    key.split('.').try_fold(settings, |v, part| v.get(part))
}

/// What deleting the account does, for the user to read before they
/// confirm. `deletes_sign_in` is the server's `limits.deletes_sign_in`.
fn deletion_notice(deletes_sign_in: bool) -> String {
    let sign_in = if deletes_sign_in {
        "Your sign-in is deleted too."
    } else {
        "Your sign-in stays: signing in again finds an empty account."
    };
    format!(
        "This deletes your Nanode account: every thread with its machines and stored files, \
         your secrets, GitHub link, devices and settings. There is no undo.\n{sign_in}\n\
         Not deleted: commits, branches and pull requests on GitHub (remove Nanode's GitHub App \
         there yourself), what the model and sandbox providers keep under their own rules, \
         and the service's logs (ids, no content)."
    )
}

pub(super) async fn delete_account(ctx: &Ctx, yes: bool) -> anyhow::Result<()> {
    let me = ctx.api.get_value("/v1/me", &[]).await?;
    let deletes_sign_in = me["limits"]["deletes_sign_in"].as_bool().unwrap_or(false);
    eprintln!("{}", deletion_notice(deletes_sign_in));
    if !yes {
        eprint!("Type delete to confirm: ");
        let _ = std::io::stderr().flush();
        let mut answer = String::new();
        std::io::stdin()
            .read_line(&mut answer)
            .context("reading the confirmation")?;
        if answer.trim() != "delete" {
            bail!("not confirmed; nothing was deleted");
        }
    }
    // The server wants a token issued in the last few minutes.
    ctx.api.sessions().lock().await.refresh().await?;
    ctx.api.delete_me().await?;
    ctx.api.sessions().lock().await.logout().await?;
    let deleting = json!({ "deleting": true, "deletes_sign_in": deletes_sign_in });
    ctx.print(&deleting, || {
        "The account is being deleted. Signed out.".to_owned()
    })
}

pub(super) async fn whoami(ctx: &Ctx) -> anyhow::Result<()> {
    let me = ctx.api.get_value("/v1/me", &[]).await?;
    let email = ctx
        .api
        .sessions()
        .lock()
        .await
        .current()
        .map(|s| s.email.clone())
        .unwrap_or_default();
    let device = ctx.settings.device_id()?;
    let user = &me["user_id"];
    let value = json!({ "user_id": user, "email": email, "device_id": device });
    ctx.print(&value, || {
        format!("{email} ({}) on device {device}", user.as_str().unwrap_or(""))
    })
}

/// `nanode usage`: the account's in a period, or one thread's.
pub(super) async fn usage(
    ctx: &Ctx,
    thread: Option<Uuid>,
    from: Option<String>,
    to: Option<String>,
) -> anyhow::Result<()> {
    let usage = match thread {
        Some(t) => ctx.api.get_value(&format!("/v1/threads/{t}/usage"), &[]).await?,
        None => {
            let period = given([("from", from), ("to", to)]);
            ctx.api.get_value("/v1/usage", &period).await?
        }
    };
    ctx.print(&usage, || usage_report(&usage))
}
