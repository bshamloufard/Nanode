use std::collections::BTreeMap;

use super::*;
use crate::config::vars::VARS;

/// An environment of these variables only.
fn env(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: BTreeMap<String, String> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    move |k| map.get(k).cloned()
}

/// The least that starts the service: every required feature set, every
/// optional one off.
const MINIMUM: &[(&str, &str)] = &[
    ("PUBLIC_BASE_URL", "https://nanode.example.test"),
    (
        "DAEMON_TOKEN_SIGNING_KEY",
        "nanode-dummy-daemon-signing-key-0123456789",
    ),
    (
        "PROXY_TOKEN_SIGNING_KEY",
        "nanode-dummy-proxy-signing-key-0123456789",
    ),
    (
        "DATABASE_URL",
        "postgres://postgres@db.example.test:5432/postgres",
    ),
    ("SUPABASE_URL", "https://project.supabase.example.test"),
    (
        "SECRETS_ENCRYPTION_KEY",
        // "nanode-dummy-secrets-key-32bytes"
        "bmFub2RlLWR1bW15LXNlY3JldHMta2V5LTMyYnl0ZXM=",
    ),
    ("DAYTONA_API_KEY", "nanode-dummy-daytona-key"),
    ("DAYTONA_SNAPSHOTS", r#"{"default": {"medium": "nanode-vm-1"}}"#),
    ("NANODE_ALLOWED_USERS", "owner@example.test"),
];

fn with(extra: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
    let mut vars: Vec<_> = MINIMUM
        .iter()
        .filter(|(k, _)| !extra.iter().any(|(e, _)| e == k))
        .copied()
        .collect();
    vars.extend(extra.iter().filter(|(_, v)| !v.is_empty()).copied());
    vars
}

fn status(report: &Report, feature: Feature) -> &Status {
    &report
        .features
        .iter()
        .find(|(f, _)| *f == feature)
        .expect("every feature")
        .1
}

fn line(report: &Report, feature: Feature) -> String {
    let prefix = format!("{} (", feature.name());
    report
        .render()
        .lines()
        .find(|l| l.starts_with(&prefix))
        .expect("a line per feature")
        .to_owned()
}

#[test]
fn an_empty_environment_names_every_variable_of_every_feature() {
    let report = check(&env(&[]));
    assert!(!report.would_start());
    let text = report.render();
    assert_eq!(text.lines().count(), Feature::ALL.len() + 1, "{text}");
    for v in VARS.iter().filter(|v| v.need != Need::Optional) {
        assert!(text.contains(v.name), "{} is not named:\n{text}", v.name);
    }
    // The model feature has no required variable of its own: what it needs
    // is the secrets key (decision 0033).
    assert!(line(&report, Feature::Model).starts_with("model (required): ok"));
    for feature in Feature::ALL.into_iter().filter(|f| *f != Feature::Model) {
        let line = line(&report, feature);
        let kind = if feature.required() {
            "required"
        } else {
            "optional"
        };
        assert!(
            line.starts_with(&format!("{} ({kind}): missing ", feature.name())),
            "{line}"
        );
        assert!(line.ends_with(feature.source()), "{line}");
    }
    assert_eq!(
        line(&report, Feature::Service),
        format!(
            "service (required): missing PUBLIC_BASE_URL, NANODE_ALLOWED_USERS, DAEMON_TOKEN_SIGNING_KEY, PROXY_TOKEN_SIGNING_KEY. {} {}",
            Feature::Service.about(),
            Feature::Service.source()
        )
    );
    assert_eq!(
        text.lines().last(),
        Some("nanode-control would not start: fix service, database, sign-in, sandbox, secrets.")
    );
}

/// H1: the service does not start without the list of who may use it, and
/// a wrong entry is named by its place, never by its value.
#[test]
fn the_allowed_users_are_required_and_checked() {
    let report = check(&env(&with(&[("NANODE_ALLOWED_USERS", "")])));
    assert!(!report.would_start());
    assert!(
        line(&report, Feature::Service).starts_with("service (required): missing NANODE_ALLOWED_USERS."),
        "{}",
        report.render()
    );
    let report = check(&env(&with(&[(
        "NANODE_ALLOWED_USERS",
        "owner@example.test, someone",
    )])));
    assert!(!report.would_start());
    let text = report.render();
    assert_eq!(
        line(&report, Feature::Service),
        "service (required): invalid NANODE_ALLOWED_USERS: entry 2 is neither an email nor a user id."
    );
    assert!(!text.contains("someone") && !text.contains("owner@"), "{text}");
    for ok in ["*", "Owner@Example.test,0193a6c2-0000-7000-8000-000000000001"] {
        let report = check(&env(&with(&[("NANODE_ALLOWED_USERS", ok)])));
        assert!(report.would_start(), "{}", report.render());
    }
}

#[test]
fn a_bind_address_that_is_not_one_stops_the_start() {
    let report = check(&env(&with(&[("NANODE_BIND_ADDR", "localhost")])));
    assert!(!report.would_start());
    assert_eq!(
        line(&report, Feature::Service),
        "service (required): invalid NANODE_BIND_ADDR: not an IP address (for example 0.0.0.0, 127.0.0.1 or ::)."
    );
    let report = check(&env(&with(&[("NANODE_BIND_ADDR", "127.0.0.1")])));
    assert!(report.would_start(), "{}", report.render());
}

#[test]
fn the_minimum_starts_with_the_optional_features_off() {
    let report = check(&env(MINIMUM));
    let text = report.render();
    assert!(report.would_start(), "{text}");
    assert_eq!(
        text.lines().last(),
        Some("nanode-control would start, with these off: storage, github, push, cron, account deletion.")
    );
    assert_eq!(line(&report, Feature::Database), "database (required): ok");
    assert_eq!(
        line(&report, Feature::Sandbox),
        "sandbox (required): ok (Daytona, sandbox class linux-vm: each machine is a VM with its own kernel)"
    );
    assert!(Config::from_lookup(env(MINIMUM)).is_ok());
}

#[test]
fn every_optional_feature_on() {
    let sealing = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode([9u8; 32])
    };
    let mut vars: Vec<(&str, &str)> = with(&[
        (
            "S3_ENDPOINT",
            "https://project.storage.example.test/storage/v1/s3",
        ),
        ("S3_REGION", "local"),
        ("S3_BUCKET", "nanode"),
        ("S3_ACCESS_KEY_ID", "nanode-dummy-id"),
        ("S3_SECRET_ACCESS_KEY", "nanode-dummy-s3"),
        (
            "CRON_SHARED_SECRET",
            "nanode-dummy-cron-secret-of-32-bytes-or-more",
        ),
        ("GITHUB_APP_ID", "12345"),
        ("GITHUB_APP_SLUG", "nanode-test"),
        ("SUPABASE_SECRET_KEY", "nanode-dummy-supabase-secret"),
    ]);
    vars.push(("SECRETS_ENCRYPTION_KEY", sealing.as_str()));
    // A GitHub App key, made here: the check parses it.
    let key = rsa_pem();
    vars.push(("GITHUB_APP_PRIVATE_KEY", key.as_str()));
    let apns = p256_pem();
    vars.extend([
        ("APNS_TEAM_ID", "TEAM000001"),
        ("APNS_KEY_ID", "KEY0000001"),
        ("APNS_PRIVATE_KEY", apns.as_str()),
        ("APNS_TOPICS", "dev.nanode.app"),
    ]);
    let report = check(&env(&vars));
    let text = report.render();
    assert!(report.would_start(), "{text}");
    assert_eq!(text.lines().last(), Some("nanode-control would start."));
    assert_eq!(
        line(&report, Feature::GitHub),
        "github (optional): ok (linking off without GITHUB_APP_CLIENT_ID, \
         GITHUB_APP_CLIENT_SECRET; webhooks off without GITHUB_WEBHOOK_SECRET)"
    );
    assert_eq!(
        line(&report, Feature::Secrets),
        "secrets (required): ok (key versions 1)"
    );
    assert_eq!(line(&report, Feature::Cron), "cron (optional): ok");
    assert_eq!(line(&report, Feature::Push), "push (optional): ok");
    assert!(!text.contains("BEGIN"), "{text}");
}

/// PKCS#8 DER as PEM. The label is put together here so no key header
/// appears in the source.
fn pem(der: &[u8]) -> String {
    use base64::Engine as _;
    let body = base64::engine::general_purpose::STANDARD.encode(der);
    let (dashes, label) = ("-----", "PRIVATE KEY");
    let mut pem = format!("{dashes}BEGIN {label}{dashes}\n");
    for chunk in body.as_bytes().chunks(64) {
        pem.push_str(std::str::from_utf8(chunk).expect("base64"));
        pem.push('\n');
    }
    pem.push_str(&format!("{dashes}END {label}{dashes}\n"));
    pem
}

/// An RSA key (a GitHub App's), made at run time.
fn rsa_pem() -> String {
    use aws_lc_rs::encoding::{AsDer as _, Pkcs8V1Der};
    let pair = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048).expect("RSA key");
    let der: Pkcs8V1Der<'static> = pair.as_der().expect("PKCS#8");
    pem(der.as_ref())
}

/// A P-256 key (an APNs `.p8`), made at run time.
fn p256_pem() -> String {
    use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
    let pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).expect("P-256 key");
    pem(pair.to_pkcs8v1().expect("PKCS#8").as_ref())
}

#[test]
fn malformed_secrets_are_named_and_never_shown() {
    let vars = with(&[
        ("DATABASE_URL", "nanode-dummy-database-marker"),
        ("DAEMON_TOKEN_SIGNING_KEY", "nanode-dummy-tiny"),
        ("SECRETS_ENCRYPTION_KEY", "nanode-dummy-sealing-marker!"),
        ("GITHUB_APP_ID", "12345"),
        ("GITHUB_APP_PRIVATE_KEY", "nanode-dummy-github-marker"),
        ("APNS_TEAM_ID", "TEAM000001"),
        ("APNS_KEY_ID", "KEY0000001"),
        ("APNS_PRIVATE_KEY", "nanode-dummy-apns-marker"),
        ("APNS_TOPICS", "dev.nanode.app"),
        ("SUPABASE_JWKS_URL", "nanode-dummy-not-a-url"),
    ]);
    let report = check(&env(&vars));
    let text = report.render();
    assert!(!report.would_start());
    for (name, value) in &vars {
        if crate::config::vars::find(name).is_some_and(|v| v.secret) {
            assert!(!text.contains(value), "{name}'s value is shown:\n{text}");
        }
    }
    let invalid = |feature: Feature| match status(&report, feature) {
        Status::Problems { missing, invalid } => {
            assert!(missing.is_empty(), "{feature:?}: {missing:?}");
            invalid.iter().map(|(n, _)| *n).collect::<Vec<_>>()
        }
        other => panic!("{feature:?} is {other:?}"),
    };
    assert_eq!(invalid(Feature::Service), ["DAEMON_TOKEN_SIGNING_KEY"]);
    assert_eq!(invalid(Feature::Database), ["DATABASE_URL"]);
    assert_eq!(invalid(Feature::SignIn), ["SUPABASE_JWKS_URL"]);
    assert_eq!(invalid(Feature::Secrets), ["SECRETS_ENCRYPTION_KEY"]);
    assert_eq!(invalid(Feature::GitHub), ["GITHUB_APP_PRIVATE_KEY"]);
    assert_eq!(invalid(Feature::Push), ["APNS_PRIVATE_KEY"]);
    assert_eq!(
        line(&report, Feature::Database),
        "database (required): invalid DATABASE_URL: not a Postgres connection URL."
    );
    assert_eq!(
        text.lines().last(),
        Some("nanode-control would not start: fix service, database, sign-in, github, push, secrets.")
    );
}

#[test]
fn a_secret_is_scrubbed_even_from_a_message_that_quotes_it() {
    let get = env(&[("CRON_SHARED_SECRET", " nanode-dummy-quoted ")]);
    let scrub = scrubber(&get);
    assert_eq!(scrub("got \"nanode-dummy-quoted\" here"), "got \"[hidden]\" here");
    // Short values that are not secrets are fixed choices the messages
    // name themselves.
    let get = env(&[
        ("NANODE_SANDBOX_PROVIDER", "local"),
        ("CRON_SHARED_SECRET", "abc"),
    ]);
    assert_eq!(
        scrubber(&get)("the local provider, abc"),
        "the local provider, abc"
    );
}

#[test]
fn a_partly_set_optional_feature_stops_the_start() {
    let report = check(&env(&with(&[("S3_ENDPOINT", "https://storage.example.test/s3")])));
    assert!(!report.would_start());
    assert_eq!(
        status(&report, Feature::Storage),
        &Status::Problems {
            missing: vec![
                "S3_REGION",
                "S3_BUCKET",
                "S3_ACCESS_KEY_ID",
                "S3_SECRET_ACCESS_KEY"
            ],
            invalid: vec![],
        }
    );
    assert!(line(&report, Feature::Storage).ends_with("Set all of its variables or none."));
    // The service itself refuses the same environment.
    assert_eq!(
        Config::from_lookup(env(&with(&[("S3_ENDPOINT", "https://storage.example.test/s3")]))).unwrap_err(),
        ConfigError::Missing("S3_REGION")
    );
}

#[test]
fn the_local_provider_is_checked_without_daytona() {
    let report = check(&env(&with(&[
        ("NANODE_SANDBOX_PROVIDER", "local"),
        ("DAYTONA_API_KEY", ""),
    ])));
    assert_eq!(
        status(&report, Feature::Sandbox),
        &Status::Problems {
            missing: vec![],
            invalid: vec![(
                "NANODE_SANDBOX_PROVIDER",
                "the local provider has no isolation; set NANODE_ALLOW_INSECURE_LOCAL_PROVIDER=1 to use it"
                    .to_owned()
            )],
        }
    );
    let report = check(&env(&with(&[
        ("NANODE_SANDBOX_PROVIDER", "local"),
        ("NANODE_ALLOW_INSECURE_LOCAL_PROVIDER", "1"),
        ("DAYTONA_API_KEY", ""),
    ])));
    assert_eq!(
        status(&report, Feature::Sandbox),
        &Status::Problems {
            missing: vec!["NANODE_LOCAL_SANDBOX_ROOT", "NANODE_LOCAL_DAEMON_BIN"],
            invalid: vec![],
        }
    );
    let report = check(&env(&with(&[
        ("NANODE_SANDBOX_PROVIDER", "local"),
        ("NANODE_ALLOW_INSECURE_LOCAL_PROVIDER", "1"),
        ("NANODE_LOCAL_SANDBOX_ROOT", "/tmp/nowhere"),
        ("NANODE_LOCAL_DAEMON_BIN", "/tmp/nowhere/nanoded"),
        ("NANODE_SANDBOX_SIZE", "local"),
        ("DAYTONA_API_KEY", ""),
    ])));
    assert!(report.would_start(), "{}", report.render());
    assert!(line(&report, Feature::Sandbox).contains("no isolation"));
}

#[test]
fn daytona_settings_are_read_by_the_adapter() {
    let report = check(&env(&with(&[
        ("DAYTONA_SNAPSHOTS", "not json"),
        ("DAYTONA_POLL_INTERVAL_MS", "soon"),
    ])));
    let Status::Problems { missing, invalid } = status(&report, Feature::Sandbox) else {
        panic!("{}", report.render());
    };
    assert!(missing.is_empty());
    let names: Vec<&str> = invalid.iter().map(|(n, _)| *n).collect();
    assert_eq!(names, ["DAYTONA_SNAPSHOTS", "DAYTONA_POLL_INTERVAL_MS"]);
    assert_eq!(
        invalid[0].1, "must be a JSON object {image: {size: snapshot}}",
        "the parser's words are left out"
    );
    assert_eq!(invalid[1].1, "must be a whole number");
}

/// Decision 0021: the class is shown, a container's shared kernel is said,
/// and a value that is neither class stops the start, naming both.
#[test]
fn the_daytona_sandbox_class_is_reported_and_checked() {
    let report = check(&env(&with(&[])));
    assert!(report.would_start(), "{}", report.render());
    let shown = line(&report, Feature::Sandbox);
    assert!(shown.contains("sandbox class linux-vm"), "{shown}");
    assert!(shown.contains("own kernel"), "{shown}");

    let report = check(&env(&with(&[("DAYTONA_SANDBOX_CLASS", "container")])));
    assert!(report.would_start(), "{}", report.render());
    let shown = line(&report, Feature::Sandbox);
    assert!(shown.contains("sandbox class container"), "{shown}");
    assert!(shown.contains("share the host's kernel"), "{shown}");
    assert!(shown.contains("not VMs"), "{shown}");
    assert!(!shown.contains("own kernel"), "{shown}");

    let report = check(&env(&with(&[("DAYTONA_SANDBOX_CLASS", "vm")])));
    assert!(!report.would_start());
    assert_eq!(
        status(&report, Feature::Sandbox),
        &Status::Problems {
            missing: vec![],
            invalid: vec![(
                "DAYTONA_SANDBOX_CLASS",
                "must be linux-vm or container".to_owned()
            )],
        }
    );
    // The service itself refuses it with the same words.
    let err = crate::config::daytona_config(env(&with(&[("DAYTONA_SANDBOX_CLASS", "vm")])))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("DAYTONA_SANDBOX_CLASS must be linux-vm or container"),
        "{err}"
    );
}

#[test]
fn the_size_and_its_rate_are_checked() {
    let report = check(&env(&with(&[("NANODE_SANDBOX_SIZE", "huge")])));
    let Status::Problems { invalid, .. } = status(&report, Feature::Sandbox) else {
        panic!("{}", report.render());
    };
    let names: Vec<&str> = invalid.iter().map(|(n, _)| *n).collect();
    assert_eq!(names, ["NANODE_RATES_FILE", "NANODE_SANDBOX_SIZE"]);
    assert_eq!(
        invalid[1].1,
        "not a size the daytona provider has (Daytona's are named in DAYTONA_SIZES)"
    );
}

#[test]
fn adapter_errors_name_their_variable() {
    let fatal = |m: &str| nanode_sandbox::ProviderError::fatal(m);
    assert_eq!(
        provider_problem(fatal("DAYTONA_API_KEY is not set")),
        ConfigError::Missing("DAYTONA_API_KEY")
    );
    assert_eq!(
        provider_problem(fatal("DAYTONA_SNAPSHOTS is not set: it names a snapshot")),
        ConfigError::Missing("DAYTONA_SNAPSHOTS")
    );
    assert_eq!(
        provider_problem(fatal("DAYTONA_API_URL is not a URL: relative URL without a base")),
        ConfigError::Invalid {
            name: "DAYTONA_API_URL",
            why: "is not a URL".to_owned()
        }
    );
    assert_eq!(
        provider_problem(fatal("snapshot mapping for image \"x\" names size \"y\"")).name(),
        "DAYTONA_SNAPSHOTS"
    );
    // A prefix of another name is not a match.
    assert_eq!(
        provider_problem(fatal("DAYTONA_API_KEYS must be")).name(),
        "DAYTONA_SNAPSHOTS"
    );
}

/// Whenever the check says the service would start, the configuration
/// reads; whenever it does not read, the check says so.
#[test]
fn the_check_and_the_start_agree() {
    let cases: Vec<Vec<(&str, &str)>> = vec![
        vec![],
        MINIMUM.to_vec(),
        with(&[("PORT", "70000")]),
        with(&[("PUBLIC_BASE_URL", "")]),
        with(&[("APNS_TEAM_ID", "TEAM000001")]),
        with(&[("NANODE_APP_LINK_URL", "javascript:alert(1)")]),
        with(&[("SECRETS_ENCRYPTION_KEYS", "1:AAAA")]),
        with(&[("NANODE_TICK_INTERVAL_SECS", "often")]),
    ];
    for vars in cases {
        let report = check(&env(&vars));
        let read = Config::from_lookup(env(&vars));
        if report.would_start() {
            assert!(read.is_ok(), "{vars:?}: {read:?}");
        }
        if let Err(e) = read {
            assert!(!report.would_start(), "{vars:?}");
            assert!(report.render().contains(e.name()), "{vars:?}: {e}");
        }
    }
}

/// A marker for each variable: plainly fake, and different for each.
fn marker(name: &str) -> String {
    format!(
        "nanode-dummy-marker-{}",
        name.to_ascii_lowercase().replace('_', "-")
    )
}

/// The output names no marker, whatever state each feature is in.
fn assert_no_marker(vars: &[(String, String)], text: &str) {
    for (name, value) in vars {
        let m = marker(name);
        if value.contains(&m) {
            assert!(!text.contains(&m), "{name}'s value is shown:\n{text}");
        }
    }
    assert!(!text.contains("nanode-dummy-marker"), "{text}");
}

/// Every variable set to a marker, in a form the code accepts where one
/// exists: every feature on and `ok`.
fn markers_that_read() -> Vec<(String, String)> {
    let sealing = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode([3u8; 32])
    };
    let mut vars: Vec<(String, String)> = Vec::new();
    for v in VARS {
        let m = marker(v.name);
        let value = match v.name {
            // Numbers and fixed choices cannot hold a marker.
            "PORT" => "8080".to_owned(),
            "NANODE_BIND_ADDR" => "127.0.0.1".to_owned(),
            "DATABASE_MAX_CONNECTIONS" | "NANODE_MAX_ACTIVE_THREADS_LIMIT" | "NANODE_MAX_SANDBOXES" => {
                "5".to_owned()
            }
            "DATABASE_IDLE_TIMEOUT_SECS" | "NANODE_TICK_INTERVAL_SECS" => "30".to_owned(),
            "NANODE_TRUSTED_PROXY_HOPS" => "2".to_owned(),
            "DAYTONA_REQUEST_TIMEOUT_SECS"
            | "DAYTONA_CREATE_TIMEOUT_SECS"
            | "DAYTONA_LIFECYCLE_TIMEOUT_SECS" => "60".to_owned(),
            "DAYTONA_POLL_INTERVAL_MS" => "500".to_owned(),
            "NANODE_SANDBOX_PROVIDER" => "daytona".to_owned(),
            "DAYTONA_SANDBOX_CLASS" => "container".to_owned(),
            "NANODE_ALLOW_INSECURE_LOCAL_PROVIDER" => "0".to_owned(),
            "NANODE_SANDBOX_SIZE" => "medium".to_owned(),
            "GITHUB_APP_ID" => "12345".to_owned(),
            "APNS_TEAM_ID" => "TEAM000001".to_owned(),
            "APNS_KEY_ID" => "KEY0000001".to_owned(),
            "NANODE_CHATGPT_SIGN_IN" | "NANODE_CLAUDE_CODE" => "on".to_owned(),
            // Two forms of one setting; one is set.
            "SECRETS_ENCRYPTION_KEYS" => continue,
            "SECRETS_ENCRYPTION_KEY" => sealing.clone(),
            "GITHUB_APP_PRIVATE_KEY" => rsa_pem(),
            "APNS_PRIVATE_KEY" => p256_pem(),
            "APNS_TOPICS" => format!("dev.{m}"),
            "DATABASE_URL" => format!("postgres://user:{m}@{m}.example.test:5432/postgres"),
            "DAYTONA_SNAPSHOTS" => format!(r#"{{"default": {{"medium": "{m}"}}}}"#),
            "DAYTONA_SIZES" => r#"{"medium": {"vcpus": 2, "memory_mib": 4096, "disk_gib": 8}}"#.to_owned(),
            "DAYTONA_POOL" => r#"{"vcpus": 10, "memory_mib": 10240, "disk_gib": 30}"#.to_owned(),
            "DAYTONA_TOOLBOX_HOST_SUFFIX" => format!("{m}.example.test"),
            "NANODE_ALLOWED_USERS" => format!("{m}@example.test"),
            "PRICING_TABLE_PATH" | "NANODE_RATES_FILE" | "NANODE_APP_LINK_URL" => continue,
            name if name.ends_with("_URL") || name == "S3_ENDPOINT" => format!("https://{m}.example.test"),
            _ => m,
        };
        vars.push((v.name.to_owned(), value));
    }
    vars
}

fn lookup(vars: &[(String, String)]) -> impl Fn(&str) -> Option<String> + '_ {
    |name| vars.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone())
}

#[test]
fn no_value_is_printed_when_every_feature_is_ok() {
    let vars = markers_that_read();
    let report = check(&lookup(&vars));
    let text = report.render();
    assert!(report.would_start(), "{text}");
    assert!(
        report.features.iter().all(|(_, s)| matches!(s, Status::Ok(_))),
        "{text}"
    );
    assert_no_marker(&vars, &text);
}

#[test]
fn no_value_is_printed_when_variables_are_missing() {
    // The required variables of every feature unset, every other one a
    // marker: the optional features are then off.
    let vars: Vec<(String, String)> = markers_that_read()
        .into_iter()
        .filter(|(name, _)| crate::config::vars::find(name).is_some_and(|v| v.need == Need::Optional))
        .collect();
    let report = check(&lookup(&vars));
    let text = report.render();
    assert!(!report.would_start());
    // The model feature has no required variable of its own: it needs the
    // secrets key, which is the secrets feature's (decision 0033).
    for feature in [
        Feature::Service,
        Feature::Database,
        Feature::SignIn,
        Feature::Sandbox,
    ] {
        assert!(
            matches!(status(&report, feature), Status::Problems { missing, .. } if !missing.is_empty()),
            "{feature:?}:\n{text}"
        );
    }
    assert_no_marker(&vars, &text);
}

#[test]
fn no_value_is_printed_when_every_variable_is_wrong() {
    // Every variable a bare marker: no URL, number, key or JSON reads.
    let vars: Vec<(String, String)> = VARS.iter().map(|v| (v.name.to_owned(), marker(v.name))).collect();
    let report = check(&lookup(&vars));
    let text = report.render();
    assert!(!report.would_start());
    assert!(text.contains("invalid "), "{text}");
    assert_no_marker(&vars, &text);
    // And with the local provider, whose paths are read too.
    let mut vars = vars;
    for (name, value) in &mut vars {
        match name.as_str() {
            "NANODE_SANDBOX_PROVIDER" => *value = "local".to_owned(),
            "NANODE_ALLOW_INSECURE_LOCAL_PROVIDER" => *value = "1".to_owned(),
            _ => {}
        }
    }
    let text = check(&lookup(&vars)).render();
    assert_no_marker(&vars, &text);
}

/// The line of the feature named `name`, from the printed report.
fn named_line(report: &Report, name: &str) -> Option<String> {
    let prefix = format!("{name} (");
    report
        .render()
        .lines()
        .find(|l| l.starts_with(&prefix))
        .map(str::to_owned)
}

/// Newcomer (1): with Daytona, the service needs a snapshot of Nanode's
/// sandbox image. Daytona's stock snapshots have no Nanode daemon in them,
/// so there is no default to fall back on.
#[test]
fn daytona_needs_a_snapshot_of_nanodes_image() {
    let report = check(&env(&with(&[("DAYTONA_SNAPSHOTS", "")])));
    assert!(!report.would_start(), "{}", report.render());
    assert_eq!(
        status(&report, Feature::Sandbox),
        &Status::Problems {
            missing: vec!["DAYTONA_SNAPSHOTS"],
            invalid: vec![],
        }
    );
    assert!(
        line(&report, Feature::Sandbox).contains("\"The sandbox image\""),
        "{}",
        report.render()
    );
    // The local provider needs none.
    let report = check(&env(&with(&[
        ("DAYTONA_SNAPSHOTS", ""),
        ("DAYTONA_API_KEY", ""),
        ("NANODE_SANDBOX_PROVIDER", "local"),
        ("NANODE_ALLOW_INSECURE_LOCAL_PROVIDER", "1"),
        ("NANODE_LOCAL_SANDBOX_ROOT", "/tmp/nowhere"),
        ("NANODE_LOCAL_DAEMON_BIN", "/tmp/nowhere/nanoded"),
        ("NANODE_SANDBOX_SIZE", "local"),
    ])));
    assert!(report.would_start(), "{}", report.render());
}

/// Newcomer (4): whether deleting an account also deletes its sign-in.
#[test]
fn account_deletion_says_what_a_deletion_leaves() {
    let off = check(&env(MINIMUM));
    let line = named_line(&off, "account deletion").expect("an account deletion line");
    assert!(
        line.starts_with("account deletion (optional): missing SUPABASE_SECRET_KEY. "),
        "{line}"
    );
    assert!(line.contains("the sign-in user stays"), "{line}");
    let last = off.render().lines().last().unwrap_or_default().to_owned();
    assert!(last.contains("account deletion"), "{last}");
    let on = check(&env(&with(&[(
        "SUPABASE_SECRET_KEY",
        "nanode-dummy-supabase-secret",
    )])));
    assert_eq!(
        named_line(&on, "account deletion").as_deref(),
        Some("account deletion (optional): ok (deleting an account also deletes the sign-in)")
    );
    assert!(!on.render().contains("nanode-dummy-supabase-secret"));
}

/// Newcomer (3): Supabase Cron reaches the service from outside, so an
/// http address does for this computer only, and the check says so.
#[test]
fn cron_with_an_http_address_says_the_jobs_need_https() {
    let secret = (
        "CRON_SHARED_SECRET",
        "nanode-dummy-cron-secret-of-32-bytes-or-more",
    );
    let report = check(&env(&with(&[
        secret,
        ("PUBLIC_BASE_URL", "http://127.0.0.1:8080"),
    ])));
    assert!(report.would_start(), "{}", report.render());
    let cron = line(&report, Feature::Cron);
    assert!(cron.starts_with("cron (optional): ok ("), "{cron}");
    assert!(cron.contains("https"), "{cron}");
    let report = check(&env(&with(&[secret])));
    assert_eq!(line(&report, Feature::Cron), "cron (optional): ok");
}

/// Newcomer (11): a value that is not a URL is said in words, not in the
/// URL parser's.
#[test]
fn a_url_without_a_scheme_is_said_plainly() {
    let report = check(&env(&with(&[("PUBLIC_BASE_URL", "nanode.example.test")])));
    assert_eq!(
        line(&report, Feature::Service),
        "service (required): invalid PUBLIC_BASE_URL: not a URL: it needs to start with https:// or http://."
    );
    let report = check(&env(&with(&[("SUPABASE_JWKS_URL", "jwks.example.test")])));
    assert!(!report.render().contains("relative URL"), "{}", report.render());
}

#[test]
fn a_leftover_server_model_key_is_named_ignored_and_never_shown() {
    // The operator holds no model key (decision 0033): one still set from
    // before is said to be ignored, and its value is not printed.
    let key = "sk-ant-fake-leftover-server-key-0123456789";
    let mut vars = MINIMUM.to_vec();
    vars.push(("ANTHROPIC_API_KEY", key));
    let report = check(&env(&vars));
    assert!(report.would_start());
    let model = line(&report, Feature::Model);
    assert!(model.contains("ANTHROPIC_API_KEY is set and ignored"), "{model}");
    assert!(!report.render().contains(key));
}
