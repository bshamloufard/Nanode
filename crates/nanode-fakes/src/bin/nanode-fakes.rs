//! Serves the fake Anthropic API, Supabase Auth, Supabase Storage's S3
//! endpoint, GitHub and Apple's push service for manual runs,
//! and prints the environment that points a control plane at them:
//!
//! ```text
//! nanode-fakes --user ada@example.test:pw-1 --repo acme/web > fakes.env
//! ```
//!
//! Each line is `NAME=value`. The GitHub App's and the push service's
//! private keys are printed with their newlines written as `\n`, which the
//! control plane's configuration turns back into newlines. Every key is
//! generated at start unless passed. The last five lines give the bundle id
//! the push fake accepts, the created users' ids, the GitHub users made for
//! each account (`login:id:session`), the repositories' ids and the
//! installations' ids, which `scripts/dev-up.sh` uses to link them.

use std::net::{IpAddr, SocketAddr};

use anyhow::{Context, bail};
use clap::Parser;
use nanode_fakes::anthropic::{FakeAnthropic, FakeAnthropicConfig};
use nanode_fakes::apns::{FakeApns, FakeApnsConfig};
use nanode_fakes::github::{FakeGitHub, FakeGitHubConfig};
use nanode_fakes::s3::{FakeS3, FakeS3Config};
use nanode_fakes::supabase_auth::{FakeSupabaseAuth, FakeSupabaseAuthConfig};

/// Fakes of the vendors a Nanode control plane talks to.
#[derive(Parser, Debug)]
#[command(version)]
struct Args {
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1")]
    host: IpAddr,
    /// Port of the Anthropic API; 0 picks a free one.
    #[arg(long, default_value_t = 0)]
    anthropic_port: u16,
    /// Port of Supabase Auth.
    #[arg(long, default_value_t = 0)]
    supabase_port: u16,
    /// Port of the GitHub REST API.
    #[arg(long, default_value_t = 0)]
    github_api_port: u16,
    /// Port of GitHub's git endpoint.
    #[arg(long, default_value_t = 0)]
    github_git_port: u16,
    /// Port of the S3 endpoint (served under `/storage/v1/s3`).
    #[arg(long, default_value_t = 0)]
    s3_port: u16,
    /// The S3 bucket.
    #[arg(long, default_value = "nanode-capsules")]
    s3_bucket: String,
    /// The largest object the S3 endpoint stores, in bytes.
    #[arg(long, default_value_t = 52_428_800)]
    s3_max_object_bytes: u64,
    /// Port of Apple's push service (h2c; development devices under
    /// `/sandbox`).
    #[arg(long, default_value_t = 0)]
    apns_port: u16,
    /// The bundle id the push service accepts as a topic. Must be a bundle
    /// id: it is printed as `APNS_TOPICS`, which the control plane checks.
    #[arg(long, default_value = nanode_fakes::apns::DEFAULT_TOPIC)]
    apns_topic: String,
    /// The model API key to accept; generated when absent.
    #[arg(long, env = "NANODE_FAKES_ANTHROPIC_API_KEY")]
    anthropic_api_key: Option<String>,
    /// A user to create, `email:password`; repeatable.
    #[arg(long = "user")]
    users: Vec<String>,
    /// A repository to create, `owner/name`, with a README on `main`;
    /// repeatable. The App is installed on every owner named.
    #[arg(long = "repo")]
    repos: Vec<String>,
    /// The GitHub App's slug.
    #[arg(long, default_value = "nanode-dev")]
    app_slug: String,
    /// The GitHub App's callback URL (the control plane's
    /// `{PUBLIC_BASE_URL}/v1/github/callback`), where the fake's install
    /// and authorise pages send the browser.
    #[arg(long)]
    github_callback_url: Option<String>,
    /// The GitHub App's webhook URL (the control plane's
    /// `{PUBLIC_BASE_URL}/v1/webhooks/github`).
    #[arg(long)]
    github_webhook_url: Option<String>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let args = Args::parse();
    let at = |port| SocketAddr::new(args.host, port);

    let anthropic = FakeAnthropic::start(FakeAnthropicConfig {
        api_key: args.anthropic_api_key.clone(),
        addr: at(args.anthropic_port),
        ..FakeAnthropicConfig::default()
    })
    .await
    .context("starting the fake Anthropic API")?;
    let auth = FakeSupabaseAuth::start(FakeSupabaseAuthConfig {
        addr: at(args.supabase_port),
        ..FakeSupabaseAuthConfig::default()
    })
    .await
    .context("starting the fake Supabase Auth")?;
    let github = FakeGitHub::start(FakeGitHubConfig {
        api_addr: at(args.github_api_port),
        git_addr: at(args.github_git_port),
        ..FakeGitHubConfig::default()
    })
    .await
    .context("starting the fake GitHub")?;
    let s3 = FakeS3::start(FakeS3Config {
        addr: at(args.s3_port),
        bucket: args.s3_bucket.clone(),
        max_object_bytes: args.s3_max_object_bytes,
        ..FakeS3Config::default()
    })
    .await
    .context("starting the fake S3")?;
    let apns = FakeApns::start(FakeApnsConfig {
        addr: at(args.apns_port),
        topics: vec![args.apns_topic.clone()],
        ..FakeApnsConfig::default()
    })
    .await
    .context("starting the fake APNs")?;

    let mut user_ids = Vec::new();
    for u in &args.users {
        let Some((email, password)) = u.split_once(':') else {
            bail!("--user takes email:password, got {u:?}");
        };
        let user = auth.create_user(email, password);
        user_ids.push(format!("{email}:{}", user.id));
    }
    let app = github.create_app(&args.app_slug);
    // Made at run time, like every other key here.
    let webhook_secret = format!("nanode-dummy-{}", uuid::Uuid::new_v4().simple());
    if let Some(url) = &args.github_callback_url {
        github.set_callback_url(app.id, url);
    }
    if let Some(url) = &args.github_webhook_url {
        github.set_webhook(app.id, url, &webhook_secret);
    }
    let mut owners: Vec<&str> = Vec::new();
    let mut repo_ids = Vec::new();
    for r in &args.repos {
        let Some((owner, name)) = r.split_once('/') else {
            bail!("--repo takes owner/name, got {r:?}");
        };
        let repo = github
            .create_repo(owner, name, "main", &[("README.md", &format!("# {name}\n"))])
            .with_context(|| format!("creating {r}"))?;
        repo_ids.push(format!("{r}:{}", repo.id));
        if !owners.contains(&owner) {
            owners.push(owner);
        }
    }
    let mut installations = Vec::new();
    let mut github_users = Vec::new();
    for owner in owners {
        let id = github
            .create_installation(
                app.id,
                owner,
                None,
                &[
                    ("contents", "write"),
                    ("pull_requests", "write"),
                    ("actions", "read"),
                    ("metadata", "read"),
                ],
            )
            .with_context(|| format!("installing the App on {owner}"))?;
        installations.push(format!("{owner}:{id}"));
        // A GitHub user named like the account is admin of its
        // repositories, so a dev user can link as it.
        let user = github.create_user(owner);
        github_users.push(format!("{}:{}:{}", user.login, user.id, user.session));
    }

    let trim = |u: &url::Url| u.as_str().trim_end_matches('/').to_owned();
    // Generated dummy keys, printed so a manual run can use them.
    let lines = [
        ("ANTHROPIC_BASE_URL", trim(anthropic.base_url())),
        // Not the server's (it holds none; decision 0033): a key a user
        // connects in Settings, on the provider's page, which the fake takes.
        ("NANODE_FAKES_USER_ANTHROPIC_KEY", anthropic.api_key().to_owned()),
        ("SUPABASE_URL", trim(auth.url())),
        ("SUPABASE_JWT_ISSUER", auth.issuer().to_owned()),
        ("SUPABASE_JWKS_URL", auth.jwks_url()),
        ("SUPABASE_JWT_AUDIENCE", auth.audience().to_owned()),
        ("SUPABASE_PUBLISHABLE_KEY", auth.publishable_key().to_owned()),
        ("SUPABASE_SECRET_KEY", auth.secret_key().to_owned()),
        ("SUPABASE_JWT_SECRET", auth.legacy_jwt_secret().to_owned()),
        ("GITHUB_API_URL", trim(github.api_url())),
        ("GITHUB_GIT_URL", trim(github.git_url())),
        ("GITHUB_API_VERSION", "2026-03-10".to_owned()),
        ("GITHUB_APP_ID", app.id.to_string()),
        ("GITHUB_APP_CLIENT_ID", app.client_id.clone()),
        ("GITHUB_APP_SLUG", app.slug.clone()),
        ("GITHUB_APP_PRIVATE_KEY", app.private_key_pem.replace('\n', "\\n")),
        ("GITHUB_APP_CLIENT_SECRET", app.client_secret.clone()),
        ("GITHUB_WEBHOOK_SECRET", webhook_secret.clone()),
        ("S3_ENDPOINT", trim(s3.endpoint())),
        ("S3_REGION", s3.region().to_owned()),
        ("S3_BUCKET", s3.bucket().to_owned()),
        ("S3_ACCESS_KEY_ID", s3.access_key_id().to_owned()),
        ("S3_SECRET_ACCESS_KEY", s3.secret_access_key().to_owned()),
        ("APNS_TEAM_ID", apns.team_id().to_owned()),
        ("APNS_KEY_ID", apns.key_id().to_owned()),
        ("APNS_PRIVATE_KEY", apns.private_key_pem().replace('\n', "\\n")),
        ("APNS_BASE_URL", trim(apns.url())),
        ("APNS_SANDBOX_BASE_URL", trim(apns.sandbox_url())),
        // The bundle ids the control plane may push to: the fake's topic.
        ("APNS_TOPICS", args.apns_topic.clone()),
        // Not read by the control plane: the bundle id a device must
        // register with to be pushed to (the same as `APNS_TOPICS`), and
        // what a dev setup needs to link a user to an installation
        // (`email:id,…` and `owner:id,…`).
        // `NANODE_FAKES_INSTALLATIONS` stays last: `scripts/dev-up.sh`
        // waits for it.
        ("NANODE_FAKES_APNS_TOPIC", args.apns_topic.clone()),
        ("NANODE_FAKES_USERS", user_ids.join(",")),
        // `login:id:session` of each GitHub user; send
        // `Cookie: user_session=<session>` to the fake's install page.
        ("NANODE_FAKES_GITHUB_USERS", github_users.join(",")),
        // `owner/name:id` of each repository.
        ("NANODE_FAKES_REPOS", repo_ids.join(",")),
        ("NANODE_FAKES_INSTALLATIONS", installations.join(",")),
    ];
    for (name, value) in lines {
        println!("{name}={value}");
    }

    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .context("installing the SIGTERM handler")?;
    tokio::select! {
        r = tokio::signal::ctrl_c() => r.context("waiting for ctrl-c")?,
        _ = term.recv() => {}
    }
    anthropic.shutdown().await;
    auth.shutdown().await;
    github.shutdown().await;
    s3.shutdown().await;
    apns.shutdown().await;
    Ok(())
}
