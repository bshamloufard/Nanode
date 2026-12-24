//! The fixture tests. Every file under `fixtures/` was written by hand from
//! the contract documents. Each is read into its type, written back, and
//! compared as JSON; then the coverage test checks that every enum value and
//! every message tag appeared in some fixture.
//!
//! File naming: `<tag>[__<variant>].json`, where `<tag>` is the message's
//! `op`, `t` or event `type` (or the HTTP body's name in `client/http`).
//! Daemon requests and responses are `req__<method>…` and `res__<method>…`;
//! error responses are `res__error__<code>`. Files starting `zz_unknown` hold
//! a tag this build does not know.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::capsule::Manifest;
use crate::client::*;
use crate::common::Usage;
use crate::coverage;
use crate::daemon::{
    ControlToDaemon, DaemonToControl, METHODS_WITH_RESULT, ModelProxyError, Response, check_result,
};
use crate::events::{Event, EventData, ItemDetail};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures");

/// Every file under `dir`, each of which must have this extension.
fn files(dir: &Path, extension: &str, out: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display()));
    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            files(&path, extension, out);
        } else if path.extension().is_some_and(|e| e == extension) {
            out.push(path);
        } else {
            panic!("not a .{extension} file: {}", path.display());
        }
    }
}

fn all_fixtures() -> Vec<(String, Value)> {
    let mut paths = Vec::new();
    files(Path::new(ROOT), "json", &mut paths);
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let rel = path
                .strip_prefix(ROOT)
                .expect("under root")
                .to_string_lossy()
                .replace('\\', "/");
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {rel}: {e}"));
            let json = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{rel} is not JSON: {e}"));
            (rel, json)
        })
        .collect()
}

/// Read `json` as `T`, write it back, and require the same JSON: as a JSON
/// value, and as text both with sorted keys (a tag after some of its fields)
/// and as this crate writes it (the tag first).
fn roundtrip<T: DeserializeOwned + Serialize>(json: &Value) -> Result<T, String> {
    let typed: T = serde_json::from_value(json.clone()).map_err(|e| format!("read: {e}"))?;
    let written = serde_json::to_string(&typed).map_err(|e| format!("write: {e}"))?;
    let read_text = |text: &str| serde_json::from_str::<T>(text).map_err(|e| format!("read text: {e}"));
    for message in [&typed, &read_text(&json.to_string())?, &read_text(&written)?] {
        let back = serde_json::to_value(message).map_err(|e| format!("write: {e}"))?;
        if &back != json {
            return Err(format!(
                "written back differently:\n  fixture: {json}\n  written: {back}"
            ));
        }
    }
    Ok(typed)
}

/// The typed view of an event must write back the same `type` and `data`.
fn check_event_data(event_type: &str, data: &Value) -> Result<EventData, String> {
    let typed =
        EventData::from_parts(event_type, data.clone()).map_err(|e| format!("data of {event_type}: {e}"))?;
    let borrowed = EventData::from_parts_ref(event_type, data).map_err(|e| format!("borrowed: {e}"))?;
    if borrowed != typed {
        return Err(format!("{event_type} read from borrowed data differs"));
    }
    let (t, d) = typed.to_parts().map_err(|e| e.to_string())?;
    if t != event_type || &d != data {
        return Err(format!(
            "typed {event_type} written back differently:\n  fixture: {data}\n  written: {d}"
        ));
    }
    Ok(typed)
}

fn check_event(event: &Event) -> Result<EventData, String> {
    check_event_data(&event.event_type, &event.data)
}

/// Fixtures are test vectors, so their numbers must be consistent: a tool
/// output's `total_bytes` is its text's length unless the text was cut.
fn check_tool_output(typed: &EventData) -> Result<(), String> {
    let (EventData::ItemStarted(e) | EventData::ItemCompleted(e)) = typed else {
        return Ok(());
    };
    let ItemDetail::ToolCall(call) = &e.item.detail else {
        return Ok(());
    };
    let Some(out) = &call.output else {
        return Ok(());
    };
    let len = out.text.len() as u64;
    let consistent = if out.truncated {
        out.total_bytes > len
    } else {
        out.total_bytes == len
    };
    if consistent {
        Ok(())
    } else {
        Err(format!(
            "output text is {len} bytes, total_bytes {} (truncated {})",
            out.total_bytes, out.truncated
        ))
    }
}

/// `stem` split into its tag and variant: `res__fs.read__file` gives
/// `["res", "fs.read", "file"]`.
fn parts(stem: &str) -> Vec<&str> {
    stem.split("__").collect()
}

fn expect_tag(actual: &str, stem: &str) -> Result<(), String> {
    let wanted = parts(stem)[0];
    if stem.starts_with("zz_unknown") || actual == wanted {
        Ok(())
    } else {
        Err(format!("file name says `{wanted}`, message is `{actual}`"))
    }
}

fn expect_unknown(is_unknown: bool, stem: &str) -> Result<(), String> {
    if is_unknown == stem.starts_with("zz_unknown") {
        Ok(())
    } else if is_unknown {
        Err("read as an unknown tag".into())
    } else {
        Err("a `zz_unknown` fixture read as a known tag".into())
    }
}

fn check_response(res: &Response, stem: &str) -> Result<(), String> {
    let p = parts(stem);
    match p.get(1).copied() {
        Some("error") => {
            let code = p.get(2).ok_or("error fixture names no code")?;
            let error = res.error.as_ref().ok_or("error fixture without `error`")?;
            if res.ok || error.code.as_str() != *code || !error.code.is_known() {
                return Err(format!("expected a failed res with known code `{code}`"));
            }
            Ok(())
        }
        Some(method) => {
            if !res.ok {
                return Err("success fixture with ok false".into());
            }
            match (&res.result, METHODS_WITH_RESULT.contains(&method)) {
                (Some(result), true) => {
                    let back =
                        check_result(method, result).map_err(|e| format!("result of {method}: {e}"))?;
                    if &back != result {
                        return Err(format!("result of {method} written back differently: {back}"));
                    }
                    Ok(())
                }
                (None, false) => Ok(()),
                (Some(_), false) => Err(format!("{method} has no result")),
                (None, true) => Err(format!("{method} needs a result")),
            }
        }
        None => Err("res fixture must be named res__<method> or res__error__<code>".into()),
    }
}

macro_rules! http_table {
    ($($name:literal => $ty:ty,)*) => {
        const HTTP_BODIES: &[&str] = &[$($name),*];

        fn check_http(name: &str, json: &Value) -> Result<(), String> {
            match name {
                $($name => roundtrip::<$ty>(json).map(|_| ()),)*
                other => Err(format!("no body type is named `{other}`")),
            }
        }
    };
}

http_table! {
    "thread" => Thread,
    "threads.create.request" => CreateThread,
    "threads.list.query" => ListThreadsQuery,
    "threads.list.response" => ThreadList,
    "threads.patch.request" => PatchThread,
    "threads.read.request" => MarkRead,
    "events.query" => EventsQuery,
    "events.page" => EventsPage,
    "messages.post.request" => NewMessage,
    "messages.post.response" => MessageAccepted,
    "approvals.decide.request" => DecideApproval,
    "artifacts.url.response" => SignedUrl,
    "usage" => Usage,
    "files.query" => FilesQuery,
    "tasks.list.response" => TaskList,
    "tasks.output.query" => TaskOutputQuery,
    "tasks.output.response" => TaskOutput,
    "tasks.stop.response" => TaskStopped,
    "files.response" => FilesResult,
    "diff.response" => DiffResult,
    "desktop.live_view.response" => LiveView,
    "desktop.control.request" => DesktopControl,
    "me" => Me,
    "settings" => Settings,
    "settings.patch.request" => SettingsPatch,
    "usage.query" => UsageQuery,
    "usage.report" => UsageReport,
    "models.response" => ModelList,
    "model_accounts.list.response" => ModelAccountList,
    "model_accounts.account" => ProviderAccount,
    "model_accounts.api_key.request" => PutModelApiKey,
    "model_accounts.claude_plan.request" => PutClaudePlan,
    "model_accounts.chatgpt.start.request" => StartChatgptSignIn,
    "model_accounts.chatgpt.start.response" => ChatgptSignInUrl,
    "model_accounts.chatgpt.finish.request" => FinishChatgptSignIn,
    "devices.register.request" => RegisterDevice,
    "devices.activity.request" => RegisterLiveActivity,
    "live.news" => LiveNews,
    "secrets.list.response" => SecretList,
    "secrets.put.request" => PutSecret,
    "github.repos.response" => GithubRepos,
    "github.install_url.response" => InstallUrl,
    "github.link.request" => GithubLink,
    "healthz.response" => Health,
    "push.payload" => PushPayload,
}

fn check(rel: &str, json: &Value) -> Result<(), String> {
    let (dir, file) = rel.rsplit_once('/').ok_or("fixture outside an area directory")?;
    let stem = file.strip_suffix(".json").ok_or("not .json")?;
    match dir {
        "events" => {
            let event: Event = roundtrip(json)?;
            expect_tag(&event.event_type, stem)?;
            let typed = check_event(&event)?;
            check_tool_output(&typed)?;
            expect_unknown(matches!(typed, EventData::Unknown { .. }), stem)
        }
        "client/ws/client" => {
            let op: ClientOp = roundtrip(json)?;
            expect_tag(op.tag(), stem)?;
            expect_unknown(matches!(op, ClientOp::Unknown { .. }), stem)
        }
        "client/ws/server" => {
            let msg: ServerMsg = roundtrip(json)?;
            expect_tag(msg.tag(), stem)?;
            if let ServerMsg::Event(e) = &msg {
                check_event(&e.event)?;
            }
            expect_unknown(matches!(msg, ServerMsg::Unknown { .. }), stem)
        }
        "client/http" => {
            let name = parts(stem)[0];
            check_http(name, json)?;
            if name == "events.page" {
                let page: EventsPage = roundtrip(json)?;
                for event in &page.events {
                    check_event(event)?;
                }
            }
            Ok(())
        }
        "client/errors" | "daemon/proxy_errors" => {
            let body: ErrorResponse = roundtrip(json)?;
            if body.error.code.as_str() != parts(stem)[0] || !body.error.code.is_known() {
                return Err(format!("file name and known code differ: {}", body.error.code));
            }
            Ok(())
        }
        "daemon/model_proxy_errors" => {
            let body: ModelProxyError = roundtrip(json)?;
            if body.kind != "error" {
                return Err(format!("type must be `error`, is `{}`", body.kind));
            }
            if body.error.code.as_str() != parts(stem)[0] || !body.error.code.is_known() {
                return Err(format!("file name and known code differ: {}", body.error.code));
            }
            let provider_types = [400, 401, 402, 403, 500].map(ModelProxyError::provider_error_type);
            if !provider_types.contains(&body.error.error_type.as_str()) {
                return Err(format!(
                    "unexpected provider error type `{}`",
                    body.error.error_type
                ));
            }
            Ok(())
        }
        "daemon/to_control" => {
            let msg: DaemonToControl = roundtrip(json)?;
            expect_tag(msg.tag(), stem)?;
            match &msg {
                DaemonToControl::Event(e) => {
                    check_tool_output(&check_event_data(&e.event_type, &e.data)?)?;
                }
                DaemonToControl::Req(req) if req.call.tag() != parts(stem)[1] => {
                    return Err(format!("file name and method differ: {}", req.call.tag()));
                }
                DaemonToControl::Res(res) => check_response(res, stem)?,
                _ => {}
            }
            expect_unknown(matches!(msg, DaemonToControl::Unknown { .. }), stem)
        }
        "daemon/to_daemon" => {
            let msg: ControlToDaemon = roundtrip(json)?;
            expect_tag(msg.tag(), stem)?;
            match &msg {
                ControlToDaemon::Req(req) if req.call.tag() != parts(stem)[1] => {
                    return Err(format!("file name and method differ: {}", req.call.tag()));
                }
                ControlToDaemon::Res(res) => check_response(res, stem)?,
                _ => {}
            }
            expect_unknown(matches!(msg, ControlToDaemon::Unknown { .. }), stem)
        }
        "capsule" => roundtrip::<Manifest>(json).map(|_| ()),
        other => Err(format!("unknown fixture directory `{other}`")),
    }
}

fn check_all() -> Vec<String> {
    let fixtures = all_fixtures();
    assert!(fixtures.len() > 100, "fixtures missing: found {}", fixtures.len());
    fixtures
        .iter()
        .filter_map(|(rel, json)| check(rel, json).err().map(|e| format!("{rel}: {e}")))
        .collect()
}

#[test]
fn every_fixture_round_trips() {
    let failures = check_all();
    assert!(
        failures.is_empty(),
        "{} fixture(s) failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Every `string_enum!` and `tagged_union!` in the crate, by name, with its
/// known values. [`every_enum_is_listed`] keeps this list complete.
fn enums() -> Vec<(&'static str, &'static [&'static str])> {
    use crate::capsule::*;
    use crate::common::*;
    use crate::daemon::*;
    use crate::events::*;
    vec![
        ("ThreadState", ThreadState::KNOWN),
        ("ThreadStateReason", ThreadStateReason::KNOWN),
        ("TurnStatus", TurnStatus::KNOWN),
        ("AbortReason", AbortReason::KNOWN),
        ("CancelReason", CancelReason::KNOWN),
        ("MessageMode", MessageMode::KNOWN),
        ("ApprovalKind", ApprovalKind::KNOWN),
        ("ApprovalDecision", ApprovalDecision::KNOWN),
        ("ResolvedBy", ResolvedBy::KNOWN),
        ("ArtifactKind", ArtifactKind::KNOWN),
        ("TerminalOwner", TerminalOwner::KNOWN),
        ("ControlHolder", ControlHolder::KNOWN),
        ("DeltaKind", DeltaKind::KNOWN),
        ("RepoProvider", RepoProvider::KNOWN),
        ("ErrorCode", crate::codes::ErrorCode::KNOWN),
        ("TriggerSource", TriggerSource::KNOWN),
        ("TurnTrigger", TurnTrigger::KNOWN),
        ("NoticeLevel", NoticeLevel::KNOWN),
        ("ToolChannel", ToolChannel::KNOWN),
        ("ToolStatus", ToolStatus::KNOWN),
        ("TaskState", TaskState::KNOWN),
        ("TaskEndStatus", TaskEndStatus::KNOWN),
        ("TaskStoppedBy", TaskStoppedBy::KNOWN),
        ("BlobFormat", BlobFormat::KNOWN),
        ("OmittedReason", OmittedReason::KNOWN),
        ("RepoWarning", RepoWarning::KNOWN),
        ("FileKind", FileKind::KNOWN),
        ("LiveViewKind", LiveViewKind::KNOWN),
        ("LivePhase", LivePhase::KNOWN),
        ("ApnsEnvironment", ApnsEnvironment::KNOWN),
        ("ModelProvider", ModelProvider::KNOWN),
        ("ModelAccountKind", ModelAccountKind::KNOWN),
        ("ModelAccountStatus", ModelAccountStatus::KNOWN),
        ("PlanStatus", PlanStatus::KNOWN),
        ("Harness", Harness::KNOWN),
        ("ClaudePlanReportStatus", ClaudePlanReportStatus::KNOWN),
        ("PresenceState", PresenceState::KNOWN),
        ("PushKind", PushKind::KNOWN),
        ("StartKind", StartKind::KNOWN),
        ("Capability", Capability::KNOWN),
        ("HarnessStatus", HarnessStatus::KNOWN),
        ("InputKind", InputKind::KNOWN),
        ("CapsuleWriteReason", CapsuleWriteReason::KNOWN),
        ("EventData", EventData::KNOWN),
        ("ItemDetail", ItemDetail::KNOWN),
        ("ClientOp", ClientOp::KNOWN),
        ("ServerMsg", ServerMsg::KNOWN),
        ("DaemonToControl", DaemonToControl::KNOWN),
        ("ControlToDaemon", ControlToDaemon::KNOWN),
        ("DaemonCall", DaemonCall::KNOWN),
        ("ControlCall", ControlCall::KNOWN),
    ]
}

/// Values that appear on no JSON wire, and so cannot have a JSON fixture.
const NOT_ON_A_JSON_WIRE: &[(&str, &str)] = &[
    // Only from the git proxy: in a `report-status` pkt-line, or in the 403
    // body a push without `report-status` gets, which has no fixture set.
    ("ErrorCode", "approval_required"),
    ("ErrorCode", "ref_not_allowed"),
];

#[test]
fn every_variant_has_a_fixture() {
    let mut failures = Vec::new();
    let seen = coverage::collect(|| failures = check_all());
    assert!(
        failures.is_empty(),
        "fixtures failed; see every_fixture_round_trips"
    );

    let mut missing = Vec::new();
    for (name, known) in enums() {
        for value in known {
            let exempt = NOT_ON_A_JSON_WIRE.contains(&(name, value));
            let present = seen.contains(&(name.to_owned(), (*value).to_owned()));
            if present == exempt {
                missing.push(format!(
                    "{name}::{value}{}",
                    if exempt { " (exempt, yet seen)" } else { "" }
                ));
            }
        }
    }
    assert!(missing.is_empty(), "no fixture for:\n{}", missing.join("\n"));
}

#[test]
fn every_body_and_result_has_a_fixture() {
    let names: BTreeSet<String> = all_fixtures().into_iter().map(|(rel, _)| rel).collect();
    let has = |prefix: &str| names.iter().any(|n| n.starts_with(prefix));
    let mut missing = Vec::new();
    for body in HTTP_BODIES {
        if !has(&format!("client/http/{body}.json")) && !has(&format!("client/http/{body}__")) {
            missing.push(format!("client/http/{body}"));
        }
    }
    for method in METHODS_WITH_RESULT {
        let ok = has(&format!("daemon/to_control/res__{method}"))
            || has(&format!("daemon/to_daemon/res__{method}"));
        if !ok {
            missing.push(format!("res__{method}"));
        }
    }
    for dir in [
        "events",
        "client/ws/client",
        "client/ws/server",
        "daemon/to_control",
        "daemon/to_daemon",
    ] {
        if !has(&format!("{dir}/zz_unknown")) {
            missing.push(format!("{dir}/zz_unknown…"));
        }
    }
    assert!(missing.is_empty(), "no fixture for:\n{}", missing.join("\n"));
}

#[test]
fn every_enum_is_listed() {
    let mut sources = Vec::new();
    files(
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")),
        "rs",
        &mut sources,
    );
    let mut declared = BTreeSet::new();
    for path in sources {
        let source =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        for marker in ["\nstring_enum! {", "\ntagged_union! {"] {
            for (at, _) in source.match_indices(marker) {
                let rest = &source[at..];
                let Some(start) = rest.find("pub enum ") else {
                    continue;
                };
                let name: String = rest[start + 9..]
                    .chars()
                    .take_while(|c| c.is_alphanumeric())
                    .collect();
                declared.insert(name);
            }
        }
    }
    let listed: BTreeSet<String> = enums().into_iter().map(|(n, _)| n.to_owned()).collect();
    assert_eq!(declared, listed);
}
