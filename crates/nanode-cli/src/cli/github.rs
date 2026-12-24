//! `nanode github`: linking a GitHub account, and what is linked.

use std::io::{BufRead as _, IsTerminal as _, Write as _};
use std::process::ExitCode;

use anyhow::{Context as _, bail};
use serde_json::json;

use super::Ctx;
use super::args::GithubAction;
use crate::output::{json_line, line};

pub(super) async fn github_command(ctx: &Ctx, action: GithubAction) -> anyhow::Result<ExitCode> {
    match action {
        GithubAction::Link { code } => {
            let code = match code {
                Some(code) => link_code(&code)?,
                None => {
                    let urls = ctx.api.github_install_url().await?;
                    if ctx.json {
                        json_line(&serde_json::to_value(&urls)?);
                    } else {
                        line(&format!(
                            "Open one of these in a browser before {} (each works once):\n\n\
                             To install Nanode's GitHub App, or add repositories to it:\n  {}\n\n\
                             If your repositories already have the App, to let Nanode see which you can reach:\n  {}\n\n\
                             The last page shows a link code.",
                            urls.expires_at.to_rfc3339(),
                            urls.url.expose(),
                            urls.authorize_url.expose()
                        ));
                    }
                    read_link_code()?
                }
            };
            match ctx.api.github_link(code).await {
                Ok(()) => {}
                Err(e) if e.code() == Some("invalid_request") => bail!(
                    "the link code did not work: it is used, older than ten minutes, mistyped, or from a \
                     linking another account started. Run `nanode github link` again"
                ),
                Err(e) => return Err(e.into()),
            }
            ctx.print(&json!({ "linked": true }), |_| {
                "Linked. `nanode github repos` lists the repositories.".to_owned()
            });
        }
        GithubAction::Repos => {
            let repos = ctx.api.github_repos().await?;
            if ctx.json {
                json_line(&serde_json::to_value(&repos)?);
            } else {
                match &repos.github_login {
                    None => line("No GitHub account is linked: run `nanode github link`."),
                    Some(login) => {
                        line(&format!("GitHub account: {login}"));
                        let mut any = false;
                        for installation in &repos.installations {
                            for r in &installation.repos {
                                any = true;
                                line(&format!("  {}/{} ({})", r.owner, r.name, r.default_branch));
                            }
                        }
                        if !any {
                            line("  No repository is linked.");
                        }
                    }
                }
            }
        }
        GithubAction::Unlink => {
            ctx.api.github_unlink().await?;
            ctx.print(&json!({ "unlinked": true }), |_| {
                "The GitHub account and its repositories are forgotten.".to_owned()
            });
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Reads the link code: a prompt on a terminal, else the first line of
/// standard input.
fn read_link_code() -> anyhow::Result<nanode_proto::Secret> {
    let mut text = String::new();
    if std::io::stdin().is_terminal() {
        eprint!("Paste the link code shown on the page: ");
        let _ = std::io::stderr().flush();
    }
    std::io::stdin()
        .lock()
        .read_line(&mut text)
        .context("reading the link code from standard input")?;
    if text.trim().is_empty() {
        bail!(
            "no link code given, so nothing is linked. Open a URL above, then run \
             `nanode github link --code <code>` with the code the last page shows (ten minutes)"
        );
    }
    link_code(&text)
}

/// The link code in what the person gave: the code itself, or the page's
/// "open the app" address that carries it as `code`. Surrounding blanks
/// are dropped; anything that cannot be a code is refused here.
fn link_code(given: &str) -> anyhow::Result<nanode_proto::Secret> {
    let given = given.trim();
    let code = match url::Url::parse(given) {
        Ok(url) => url
            .query_pairs()
            .find(|(k, _)| k == "code")
            .map(|(_, v)| v.into_owned())
            .context("that address carries no link code")?,
        Err(_) => given.to_owned(),
    };
    if code.is_empty()
        || !code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        bail!("that is not a link code: it is letters, digits, - and _ only, as the page shows it");
    }
    Ok(nanode_proto::Secret::new(code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_code_is_read_from_the_code_or_the_app_address() {
        let code = "Zm9vYmFyLWJhel9xdXV4LTAxMjM0NTY3ODkwMTIzNDU";
        assert_eq!(link_code(&format!("  {code}\n")).unwrap().expose(), code);
        assert_eq!(
            link_code(&format!("nanode://link?code={code}")).unwrap().expose(),
            code
        );
        assert!(link_code("").is_err());
        assert!(link_code("two words").is_err());
        assert!(link_code("<code id=\"link-code\">").is_err());
        assert!(link_code("https://example.test/no-code").is_err());
    }
}
