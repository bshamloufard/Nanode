//! `nanode secrets`: the secrets given to the agents of every thread.

use std::io::IsTerminal as _;
use std::process::ExitCode;

use anyhow::{Context as _, bail};
use serde_json::json;

use super::Ctx;
use super::args::SecretsAction;
use crate::output::{json_line, line};
use crate::tty;

pub(super) async fn secrets_command(ctx: &Ctx, action: SecretsAction) -> anyhow::Result<ExitCode> {
    match action {
        SecretsAction::List => {
            let list = ctx.api.secrets().await?;
            if ctx.json {
                json_line(&serde_json::to_value(&list)?);
            } else if list.secrets.is_empty() {
                line("No secrets.");
            } else {
                for s in &list.secrets {
                    line(&format!("{:<24} set {}", s.name, s.updated_at.to_rfc3339()));
                }
            }
        }
        SecretsAction::Set { name } => {
            check_secret_name(&name)?;
            let value = read_secret_value(&name).await?;
            ctx.api.put_secret(&name, value).await?;
            ctx.print(&json!({ "name": name, "saved": true }), |v| {
                format!("Saved {}.", v["name"].as_str().unwrap_or(""))
            });
        }
        SecretsAction::Delete { name } => {
            check_secret_name(&name)?;
            ctx.api.delete_secret(&name).await?;
            ctx.print(&json!({ "name": name, "deleted": true }), |v| {
                format!("Deleted {}.", v["name"].as_str().unwrap_or(""))
            });
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The server checks names too; checking here keeps a name that is not one
/// out of the request's path.
fn check_secret_name(name: &str) -> anyhow::Result<()> {
    if !nanode_proto::client::is_valid_secret_name(name) {
        bail!("{name:?} is not a secret name: capital letters, digits and _, not starting with a digit");
    }
    Ok(())
}

/// A secret's value from standard input: typed without echo when it is a
/// terminal, else read to its end. One final newline is dropped, so
/// `echo value | nanode secrets set NAME` sets `value`.
async fn read_secret_value(name: &str) -> anyhow::Result<nanode_proto::Secret> {
    let value = if std::io::stdin().is_terminal() {
        tty::prompt_hidden(&format!("Value of {name}: ")).await?
    } else {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
            .context("reading the value from standard input (it must be UTF-8)")?;
        let trimmed = text
            .strip_suffix("\r\n")
            .or_else(|| text.strip_suffix('\n'))
            .unwrap_or(&text)
            .len();
        text.truncate(trimmed);
        text
    };
    if value.is_empty() {
        bail!("no value given");
    }
    Ok(nanode_proto::Secret::new(value))
}
