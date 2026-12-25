//! What the settings accept, refuse and default to.

use super::read::{DEFAULT_BETAS, DEFAULT_MODEL};
use super::*;

/// "nanode-dummy-secrets-key-32bytes" in base64.
const SEALING_KEY: &str = "bmFub2RlLWR1bW15LXNlY3JldHMta2V5LTMyYnl0ZXM=";

#[test]
fn the_app_link_url_is_checked() {
    let with = |value: &'static str| {
        move |name: &str| match name {
            "NANODE_APP_LINK_URL" => Some(value.to_owned()),
            "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
            "DATABASE_URL" => Some("x".to_owned()),
            "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
            "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
            "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
            _ => None,
        }
    };
    for good in ["https://app.example.test/link", "nanode://link?from=web"] {
        let c = Config::from_lookup(with(good)).unwrap();
        assert_eq!(c.app_link_url.unwrap().as_str(), good);
    }
    for bad in [
        "javascript:alert(1)",
        "JavaScript:alert(1)",
        "data:text/html,x",
        "vbscript:x",
        "file:///etc/passwd",
        "blob:https://example.test/x",
        "not a url",
    ] {
        assert!(
            matches!(
                Config::from_lookup(with(bad)),
                Err(ConfigError::Invalid {
                    name: "NANODE_APP_LINK_URL",
                    ..
                })
            ),
            "{bad}"
        );
    }
    assert!(Config::for_tests().app_link_url.is_none());
}

#[test]
fn test_configuration_is_complete_and_names_no_real_host() {
    let c = Config::for_tests();
    assert_eq!(c.default_model, DEFAULT_MODEL);
    assert_eq!(
        c.anthropic.allowed_models,
        crate::models::default_allowed(&ModelProvider::Anthropic)
    );
    assert!(c.anthropic.allowed_models.contains(&c.default_model));
    assert_eq!(
        c.openai.allowed_models,
        crate::models::default_allowed(&ModelProvider::Openai)
    );
    assert_eq!(c.openai.base_url.as_str(), "https://api.openai.com/v1");
    assert!(!c.openai.chatgpt_sign_in);
    assert_eq!(c.providers(), [ModelProvider::Anthropic, ModelProvider::Openai]);
    assert_eq!(c.anthropic.allowed_betas.len(), 9);
    assert_eq!(c.anthropic.allowed_betas.join(","), DEFAULT_BETAS);
    assert_eq!(c.harness("claude-opus-5-5"), Harness::ClaudeCode);
    assert_eq!(c.harness("gpt-6.2-sol"), Harness::Pi);
    assert_eq!(c.auth.issuer, "http://127.0.0.1:1/auth/v1");
    assert_eq!(
        c.auth.jwks_url.as_str(),
        "http://127.0.0.1:1/auth/v1/.well-known/jwks.json"
    );
    assert_eq!(c.git_proxy_url(), "http://127.0.0.1:1/v1/git/github/");
    assert_eq!(c.sandbox, SandboxProviderConfig::Daytona);
    assert!(c.github_app.is_none());
    assert!(c.token_signer().is_ok());
}

#[test]
fn model_accounts_settings() {
    let with = |extra: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            if let Some((_, v)) = extra.iter().find(|(n, _)| *n == name) {
                return Some((*v).to_owned());
            }
            match name {
                "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
                "DATABASE_URL" => Some("x".to_owned()),
                "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
                "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
                "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
                _ => None,
            }
        }
    };
    // The server runs Anthropic's models, on users' own accounts.
    let c = Config::from_lookup(with(&[])).unwrap();
    assert_eq!(
        c.model_provider("claude-opus-5-5"),
        Some(ModelProvider::Anthropic)
    );
    assert_eq!(c.model_provider("gpt-6.2-sol"), Some(ModelProvider::Openai));
    assert_eq!(c.model_provider("gpt-1"), None);

    let c = Config::from_lookup(with(&[
        ("OPENAI_ALLOWED_MODELS", "gpt-6.2-sol, gpt-x"),
        ("OPENAI_BASE_URL", "http://127.0.0.1:9/v1/"),
        ("NANODE_CHATGPT_SIGN_IN", "on"),
        ("NANODE_DEFAULT_MODEL", "gpt-6-luna"),
    ]))
    .unwrap();
    assert_eq!(c.openai.allowed_models, ["gpt-6.2-sol", "gpt-x", "gpt-6-luna"]);
    assert_eq!(c.openai.base_url.as_str(), "http://127.0.0.1:9/v1");
    assert!(c.openai.chatgpt_sign_in);
    assert!(!c.anthropic.allowed_models.contains(&"gpt-6-luna".to_owned()));

    let c = Config::from_lookup(with(&[("OPENAI_ALLOWED_MODELS", "none")])).unwrap();
    assert_eq!(c.providers(), [ModelProvider::Anthropic]);

    for bad in [
        &[("NANODE_CHATGPT_SIGN_IN", "yes")][..],
        &[("OPENAI_ALLOWED_MODELS", "m"), ("ANTHROPIC_ALLOWED_MODELS", "m")][..],
    ] {
        assert!(matches!(
            Config::from_lookup(with(bad)),
            Err(ConfigError::Invalid { .. })
        ));
    }
}

/// H1: unset, the service caps its machines; 0 still says "no cap".
#[test]
fn the_machines_are_capped_unless_told_otherwise() {
    let with = |cap: Option<&'static str>| {
        move |name: &str| match name {
            "NANODE_MAX_SANDBOXES" => cap.map(str::to_owned),
            "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
            "DATABASE_URL" => Some("x".to_owned()),
            "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
            "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
            "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
            _ => None,
        }
    };
    assert_eq!(Config::from_lookup(with(None)).unwrap().max_sandboxes, 20);
    assert_eq!(Config::from_lookup(with(Some("0"))).unwrap().max_sandboxes, 0);
    assert_eq!(Config::from_lookup(with(Some("3"))).unwrap().max_sandboxes, 3);
}

#[test]
fn a_count_too_large_to_hold_is_refused_not_replaced() {
    for name in [
        "NANODE_MAX_ACTIVE_THREADS_LIMIT",
        "DATABASE_MAX_CONNECTIONS",
        "NANODE_TRUSTED_PROXY_HOPS",
    ] {
        let error = Config::from_lookup(|asked| match asked {
            _ if asked == name => Some("5000000000".to_owned()),
            "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
            "DATABASE_URL" => Some("x".to_owned()),
            "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
            "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
            "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
            _ => None,
        })
        .expect_err(name);
        assert_eq!(
            error,
            ConfigError::Invalid {
                name,
                why: "too large".to_owned()
            }
        );
    }
}

/// H1: the service does not start without the list.
#[test]
fn the_allowed_users_are_required() {
    let with = |list: Option<&'static str>| {
        move |name: &str| match name {
            "NANODE_ALLOWED_USERS" => list.map(str::to_owned),
            "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
            "DATABASE_URL" => Some("x".to_owned()),
            "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
            "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
            _ => None,
        }
    };
    for missing in [None, Some(""), Some(" , ")] {
        assert_eq!(
            Config::from_lookup(with(missing)).unwrap_err(),
            ConfigError::Missing("NANODE_ALLOWED_USERS")
        );
    }
    assert!(matches!(
        Config::from_lookup(with(Some("*, a@example.test"))),
        Err(ConfigError::Invalid {
            name: "NANODE_ALLOWED_USERS",
            ..
        })
    ));
    assert_eq!(
        Config::from_lookup(with(Some("*"))).unwrap().auth.allowed_users,
        crate::auth::AllowedUsers::Anyone
    );
}

/// Newcomer (1): the control plane takes no stock Daytona snapshot.
#[test]
fn daytona_needs_a_snapshot_named() {
    let with = |snapshots: Option<&'static str>| {
        move |name: &str| match name {
            "DAYTONA_API_KEY" => Some("nanode-dummy-daytona".to_owned()),
            "DAYTONA_SNAPSHOTS" => snapshots.map(str::to_owned),
            _ => None,
        }
    };
    for unset in [None, Some(""), Some("  ")] {
        let err = daytona_config(with(unset)).unwrap_err().to_string();
        assert!(err.contains("DAYTONA_SNAPSHOTS is not set"), "{err}");
    }
    let config = daytona_config(with(Some(r#"{"default": {"medium": "nanode-vm-1"}}"#))).expect("config");
    assert_eq!(config.snapshot_for("default", "medium"), Some("nanode-vm-1"));
    assert_eq!(config.snapshot_for("default", "small"), None);
}

/// Newcomer (8): a trailing slash on PUBLIC_BASE_URL is dropped where
/// it is read, so every address built from it is the same either way.
#[test]
fn a_trailing_slash_on_the_public_address_is_dropped() {
    let with = |public: &'static str| {
        move |name: &str| match name {
            "PUBLIC_BASE_URL" => Some(public.to_owned()),
            "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
            "DATABASE_URL" => Some("x".to_owned()),
            "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
            "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
            "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
            _ => None,
        }
    };
    for (a, b) in [
        ("https://nanode.example.test", "https://nanode.example.test/"),
        ("https://example.test/nanode", "https://example.test/nanode/"),
    ] {
        let a = Config::from_lookup(with(a)).expect("config");
        let b = Config::from_lookup(with(b)).expect("config");
        assert_eq!(a.public_base_url, b.public_base_url);
        assert_eq!(a.git_proxy_url(), b.git_proxy_url());
        assert!(!a.git_proxy_url().contains("//v1"), "{}", a.git_proxy_url());
    }
}

/// Newcomer (11): the URL parser's words are not passed through.
#[test]
fn a_value_that_is_not_a_url_is_said_plainly() {
    let with = |link: &'static str| {
        move |name: &str| match name {
            "NANODE_APP_LINK_URL" => Some(link.to_owned()),
            "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
            "DATABASE_URL" => Some("x".to_owned()),
            "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
            "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
            "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
            _ => None,
        }
    };
    let err = Config::from_lookup(with("app.example.test/link")).unwrap_err();
    assert_eq!(
        err,
        ConfigError::Invalid {
            name: "NANODE_APP_LINK_URL",
            why: "not a URL: it needs to start with a scheme, such as https:// or nanode://".to_owned(),
        }
    );
}

#[test]
fn debug_shows_no_secret() {
    let shown = format!("{:?}", Config::for_tests());
    assert!(!shown.contains("sk-ant-fake"), "{shown}");
    assert!(!shown.contains("signing-key"), "{shown}");
    assert!(!shown.contains("postgres://"), "{shown}");
}

#[test]
fn missing_and_invalid_are_named() {
    assert_eq!(
        Config::from_lookup(|_| None).unwrap_err(),
        ConfigError::Missing("SUPABASE_URL")
    );
    let short_key = |name: &str| match name {
        "DAEMON_TOKEN_SIGNING_KEY" => Some("short".to_owned()),
        "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
        "DATABASE_URL" => Some("x".to_owned()),
        "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
        _ => None,
    };
    assert!(matches!(
        Config::from_lookup(short_key),
        Err(ConfigError::Invalid {
            name: "DAEMON_TOKEN_SIGNING_KEY",
            ..
        })
    ));
}

#[test]
fn the_bind_address_is_what_was_asked_for() {
    let with = |addr: Option<&'static str>| {
        move |name: &str| match name {
            "NANODE_BIND_ADDR" => addr.map(str::to_owned),
            "PORT" => Some("0".to_owned()),
            "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
            "DATABASE_URL" => Some("x".to_owned()),
            "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
            "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
            "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
            _ => None,
        }
    };
    let reach = |port: u16, host: [u8; 4]| {
        std::net::TcpStream::connect_timeout(
            &std::net::SocketAddr::from((host, port)),
            Duration::from_secs(2),
        )
        .is_ok()
    };

    // The default is every IPv4 address, as a container needs.
    let every = Config::from_lookup(with(None)).unwrap();
    assert_eq!(every.listen_addr().to_string(), "0.0.0.0:0");
    let listener = std::net::TcpListener::bind(every.listen_addr()).unwrap();
    let port = listener.local_addr().unwrap().port();
    assert!(reach(port, [127, 0, 0, 1]));
    // Linux routes all of 127.0.0.0/8 to the loopback interface, so a
    // second local address is at hand without any set-up.
    let second_reachable = reach(port, [127, 0, 0, 2]);
    drop(listener);

    // 127.0.0.1: the listener is there and nowhere else.
    let local = Config::from_lookup(with(Some("127.0.0.1"))).unwrap();
    let listener = std::net::TcpListener::bind(local.listen_addr()).unwrap();
    let addr = listener.local_addr().unwrap();
    assert_eq!(addr.ip().to_string(), "127.0.0.1");
    assert!(reach(addr.port(), [127, 0, 0, 1]));
    if second_reachable {
        assert!(!reach(addr.port(), [127, 0, 0, 2]));
    }

    let v6 = Config::from_lookup(with(Some("::"))).unwrap();
    assert_eq!(v6.bind_addr.to_string(), "::");

    for bad in ["localhost", "0.0.0.0:8080", "256.0.0.1", "every"] {
        assert!(
            matches!(
                Config::from_lookup(with(Some(bad))),
                Err(ConfigError::Invalid {
                    name: "NANODE_BIND_ADDR",
                    ..
                })
            ),
            "{bad}"
        );
    }
}

#[test]
fn the_cron_secret_is_as_long_as_a_signing_key() {
    let with = |secret: Option<String>| {
        move |name: &str| match name {
            "CRON_SHARED_SECRET" => secret.clone(),
            "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
            "DATABASE_URL" => Some("x".to_owned()),
            "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
            "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
            "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
            _ => None,
        }
    };
    assert!(
        Config::from_lookup(with(None))
            .unwrap()
            .cron_shared_secret
            .is_none()
    );
    assert!(
        Config::from_lookup(with(Some(" ".to_owned())))
            .unwrap()
            .cron_shared_secret
            .is_none()
    );
    assert!(matches!(
        Config::from_lookup(with(Some("c".repeat(31)))),
        Err(ConfigError::Invalid {
            name: "CRON_SHARED_SECRET",
            ..
        })
    ));
    let config = Config::from_lookup(with(Some("c".repeat(32)))).unwrap();
    assert_eq!(config.cron_shared_secret.unwrap().expose(), "c".repeat(32));
}

#[test]
fn the_local_provider_needs_the_explicit_switch() {
    let base = |name: &str| match name {
        "NANODE_SANDBOX_PROVIDER" => Some("local".to_owned()),
        "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
        "DATABASE_URL" => Some("x".to_owned()),
        "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
        "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
        "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
        _ => None,
    };
    assert!(matches!(
        Config::from_lookup(base),
        Err(ConfigError::Invalid {
            name: "NANODE_SANDBOX_PROVIDER",
            ..
        })
    ));
}

#[test]
fn push_needs_its_topics() {
    let with = |topics: Option<&'static str>| {
        move |name: &str| match name {
            "APNS_TEAM_ID" => Some("TEAM000001".to_owned()),
            "APNS_KEY_ID" => Some("KEY0000001".to_owned()),
            "APNS_PRIVATE_KEY" => Some("pem".to_owned()),
            "APNS_TOPICS" => topics.map(str::to_owned),
            "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
            "DATABASE_URL" => Some("x".to_owned()),
            "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
            "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
            "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
            _ => None,
        }
    };
    assert_eq!(
        Config::from_lookup(with(None)).unwrap_err(),
        ConfigError::Missing("APNS_TOPICS")
    );
    assert_eq!(
        Config::from_lookup(with(Some(" , "))).unwrap_err(),
        ConfigError::Missing("APNS_TOPICS")
    );
    assert!(matches!(
        Config::from_lookup(with(Some("dev.nanode.app, not a bundle"))),
        Err(ConfigError::Invalid {
            name: "APNS_TOPICS",
            ..
        })
    ));
    let config = Config::from_lookup(with(Some(" dev.nanode.app,dev.nanode.app-beta ,dev.nanode.app")))
        .expect("config");
    assert_eq!(
        config.apns.expect("push on").topics,
        ["dev.nanode.app", "dev.nanode.app-beta"]
    );
    // Without a team, push is off and no topic is needed.
    assert!(Config::for_tests().apns.is_none());
}

#[test]
fn the_sign_in_admin_key_and_proxy_hops_are_read() {
    let with = |key: Option<&'static str>, hops: Option<&'static str>| {
        move |name: &str| match name {
            "SUPABASE_SECRET_KEY" => key.map(str::to_owned),
            "NANODE_TRUSTED_PROXY_HOPS" => hops.map(str::to_owned),
            "PUBLIC_BASE_URL" => Some("http://127.0.0.1:1".to_owned()),
            "SUPABASE_URL" => Some("http://127.0.0.1:2/".to_owned()),
            "DATABASE_URL" => Some("x".to_owned()),
            "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
            "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
            "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
            _ => None,
        }
    };
    let none = Config::from_lookup(with(None, None)).expect("config");
    assert!(none.sign_in_admin.is_none());
    assert_eq!(none.trusted_proxy_hops, 0);
    let set = Config::from_lookup(with(Some("sb_secret_dummy"), Some("2"))).expect("config");
    let admin = set.sign_in_admin.expect("the admin API");
    assert_eq!(admin.auth_url.as_str(), "http://127.0.0.1:2/auth/v1");
    assert_eq!(admin.secret_key.expose(), "sb_secret_dummy");
    assert_eq!(set.trusted_proxy_hops, 2);
    assert!(!format!("{:?}", Config::from_lookup(with(Some("sb_secret_dummy"), None))).contains("dummy"));
    assert!(matches!(
        Config::from_lookup(with(None, Some("one"))),
        Err(ConfigError::Invalid {
            name: "NANODE_TRUSTED_PROXY_HOPS",
            ..
        })
    ));
}

#[test]
fn the_local_agent_user_is_optional() {
    let with = |agent_user: Option<&'static str>| {
        move |name: &str| match name {
            "NANODE_SANDBOX_PROVIDER" => Some("local".to_owned()),
            "NANODE_ALLOW_INSECURE_LOCAL_PROVIDER" => Some("1".to_owned()),
            "NANODE_LOCAL_SANDBOX_ROOT" => Some("/tmp/sandboxes".to_owned()),
            "NANODE_LOCAL_DAEMON_BIN" => Some("/usr/local/bin/nanoded".to_owned()),
            "NANODE_LOCAL_AGENT_USER" => agent_user.map(str::to_owned),
            "PUBLIC_BASE_URL" | "SUPABASE_URL" => Some("http://127.0.0.1:1".to_owned()),
            "DATABASE_URL" => Some("x".to_owned()),
            "NANODE_ALLOWED_USERS" => Some("*".to_owned()),
            "DAEMON_TOKEN_SIGNING_KEY" | "PROXY_TOKEN_SIGNING_KEY" => Some("k".repeat(32)),
            "SECRETS_ENCRYPTION_KEY" => Some(SEALING_KEY.to_owned()),
            _ => None,
        }
    };
    let agent_user = |config: Config| match config.sandbox {
        SandboxProviderConfig::Local(local) => local.agent_user,
        other => panic!("not the local provider: {other:?}"),
    };
    assert_eq!(agent_user(Config::from_lookup(with(None)).expect("config")), None);
    assert_eq!(
        agent_user(Config::from_lookup(with(Some(" "))).expect("config")),
        None
    );
    assert_eq!(
        agent_user(Config::from_lookup(with(Some("agent"))).expect("config")).as_deref(),
        Some("agent")
    );
}
