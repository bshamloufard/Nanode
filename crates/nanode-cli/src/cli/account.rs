//! The account: who is signed in, its settings, and deleting it.

use std::io::Write as _;
use std::process::ExitCode;

use anyhow::{Context as _, bail};
use serde_json::{Value, json};

use super::Ctx;
use crate::tty;

pub(super) async fn prompt_password() -> anyhow::Result<String> {
    let password = tty::prompt_hidden("Password: ").await?;
    if password.is_empty() {
        bail!("no password given");
    }
    Ok(password)
}

pub(super) async fn whoami(ctx: &Ctx) -> anyhow::Result<ExitCode> {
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
    let value = json!({ "user_id": me["user_id"], "email": email, "device_id": device });
    ctx.print(&value, |v| {
        format!(
            "{} ({}) on device {}",
            v["email"].as_str().unwrap_or(""),
            v["user_id"].as_str().unwrap_or(""),
            v["device_id"].as_str().unwrap_or("")
        )
    });
    Ok(ExitCode::SUCCESS)
}

pub(super) async fn settings_command(
    ctx: &Ctx,
    action: Option<String>,
    key: Option<String>,
    value: Option<String>,
) -> anyhow::Result<ExitCode> {
    match action.as_deref() {
        None | Some("get") => {
            let me = ctx.api.get_value("/v1/me", &[]).await?;
            let settings = &me["settings"];
            let shown = match &key {
                Some(k) => setting_at(settings, k).with_context(|| format!("no setting {k}"))?,
                None => settings.clone(),
            };
            ctx.print(&shown, |v| match v {
                Value::Object(map) => map
                    .iter()
                    .map(|(k, v)| format!("{k} = {v}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
                other => other.to_string(),
            });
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
            let settings = ctx.api.patch_settings(&patch).await?;
            ctx.print(&settings, |_| "Saved.".to_owned());
        }
        Some(other) => bail!("unknown settings action {other:?}: use get or set"),
    }
    Ok(ExitCode::SUCCESS)
}

fn setting_at(settings: &Value, key: &str) -> Option<Value> {
    key.split('.').try_fold(settings, |v, part| v.get(part)).cloned()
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

pub(super) async fn delete_account(ctx: &Ctx, yes: bool) -> anyhow::Result<ExitCode> {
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
    ctx.print(
        &json!({ "deleting": true, "deletes_sign_in": deletes_sign_in }),
        |_| "The account is being deleted. Signed out.".to_owned(),
    );
    Ok(ExitCode::SUCCESS)
}
