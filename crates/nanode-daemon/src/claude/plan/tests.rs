//! What a run starts on and how it goes on, for each state of the plan and the key.

use super::*;
use chrono::TimeZone;
use nanode_proto::Secret;

fn fwd() -> SocketAddr {
    "127.0.0.1:4100".parse().expect("addr")
}

fn connected() -> DateTime<Utc> {
    Utc.timestamp_opt(1_790_000_000, 0).single().expect("a time")
}

fn answer(token: bool, resets_at: Option<DateTime<Utc>>, user_key: bool) -> ClaudePlanGetResult {
    ClaudePlanGetResult {
        token: token.then(|| Secret::new("sk-ant-oat01-fake-dummy")),
        resets_at,
        user_key,
        connected_at: token.then(connected),
    }
}

#[test]
fn the_plan_is_used_first_and_the_key_while_it_is_used_up() {
    let now = Utc::now();
    let mut plan = Plan::default();
    assert_eq!(plan.before_run(now, fwd(), false), BeforeRun::Ask);
    plan.on_answer(Some(answer(true, None, true)));
    let plan_cred = Credential::Plan(Secret::new("sk-ant-oat01-fake-dummy"));
    assert_eq!(plan.wanted(now, fwd()), plan_cred.clone());
    plan.started(plan_cred.clone());
    assert_eq!(plan.before_run(now, fwd(), false), BeforeRun::Go);

    // The plan runs out mid-run: reported once, and the run goes on on
    // the key.
    let reset = now + chrono::TimeDelta::hours(2);
    assert_eq!(
        plan.on_limited(Some(reset), now),
        Some(ClaudePlanReportParams {
            status: ClaudePlanReportStatus::Limited,
            resets_at: Some(reset),
            connected_at: connected(),
        })
    );
    assert_eq!(plan.on_limited(Some(reset), now), None);
    assert_eq!(
        plan.on_run_end(false, true),
        (RunEnd::SwitchToKey(Why::Limited), None)
    );
    assert_eq!(plan.wanted(now, fwd()), Credential::Key { forwarder: fwd() });
    // Asked again before the start, even if the control plane has not
    // taken the report yet: the reset Claude Code gave stands.
    plan.on_answer(Some(answer(true, None, true)));
    assert_eq!(plan.wanted(now, fwd()), Credential::Key { forwarder: fwd() });
    plan.started(Credential::Key { forwarder: fwd() });
    assert_eq!(plan.before_run(now, fwd(), false), BeforeRun::Go);
    // A limit while on the key is nothing to report.
    assert_eq!(plan.on_limited(None, now), None);

    // After the reset, the next run asks and goes back to the plan.
    let later = reset + chrono::TimeDelta::minutes(1);
    assert_eq!(plan.before_run(later, fwd(), false), BeforeRun::Ask);
    plan.on_answer(Some(answer(true, Some(reset), true)));
    assert_eq!(plan.before_run(later, fwd(), true), BeforeRun::Restart);
    plan.started(plan.wanted(later, fwd()));
    assert_eq!(plan.mode(), Some(Mode::Plan));
    // A run that worked says so.
    let (end, report) = plan.on_run_end(false, false);
    assert_eq!(end, RunEnd::Finish(None));
    assert_eq!(
        report.map(|r| (r.status, r.connected_at)),
        Some((ClaudePlanReportStatus::Ok, connected()))
    );
    assert_eq!(plan.on_run_end(false, false), (RunEnd::Finish(None), None));
}

#[test]
fn without_a_key_the_turn_ends_naming_the_reset() {
    let now = Utc::now();
    let mut plan = Plan::default();
    plan.on_answer(Some(answer(true, None, false)));
    plan.started(plan.wanted(now, fwd()));
    let reset = now + chrono::TimeDelta::hours(2);
    assert!(plan.on_limited(Some(reset), now).is_some());
    let (end, report) = plan.on_run_end(false, true);
    assert_eq!(report, None);
    let RunEnd::Finish(Some(error)) = end else {
        panic!("{end:?}")
    };
    assert_eq!(error.code, codes::USAGE_LIMIT.into());
    let named = reset.format("%Y-%m-%d %H:%M UTC").to_string();
    assert!(error.message.contains(&named), "{}", error.message);
    // Still on the plan (it says when it resets): no restart.
    assert_eq!(plan.before_run(now, fwd(), false), BeforeRun::Go);
    // A reset already past is no reset: none is named.
    plan.started(plan.wanted(now, fwd()));
    assert!(
        plan.on_limited(Some(now - chrono::TimeDelta::hours(1)), now)
            .is_some()
    );
    let (end, _) = plan.on_run_end(false, true);
    let RunEnd::Finish(Some(error)) = end else {
        panic!("{end:?}")
    };
    assert!(!error.message.contains(" UTC"), "{}", error.message);
}

#[test]
fn a_plan_used_up_with_no_reset_ahead_stays_on_the_key() {
    let now = Utc::now();
    let mut plan = Plan::default();
    plan.on_answer(Some(answer(true, None, true)));
    plan.turn_started();
    plan.started(plan.wanted(now, fwd()));
    // No reset, or one already past: five hours are assumed, and said.
    for given in [None, Some(now - chrono::TimeDelta::minutes(5))] {
        plan.started(Credential::Plan(Secret::new("sk-ant-oat01-fake-dummy")));
        let report = plan.on_limited(given, now).expect("a report");
        assert_eq!(report.status, ClaudePlanReportStatus::Limited);
        assert_eq!(report.resets_at, Some(now + ASSUMED_RESET));
        plan.limited_in_run = false;
    }
    plan.on_limited(None, now);
    assert_eq!(
        plan.on_run_end(false, true),
        (RunEnd::SwitchToKey(Why::Limited), None)
    );
    let key = Credential::Key { forwarder: fwd() };
    assert_eq!(plan.wanted(now, fwd()), key);
    // An answer that knows of no limit does not bring the plan back...
    plan.on_answer(Some(answer(true, None, true)));
    assert_eq!(plan.wanted(now, fwd()), key);
    // ...nor one whose reset is past.
    plan.on_answer(Some(answer(true, Some(now - chrono::TimeDelta::hours(1)), true)));
    assert_eq!(plan.wanted(now, fwd()), key);
    plan.started(key.clone());
    assert_eq!(plan.before_run(now, fwd(), true), BeforeRun::Go);

    // Once a turn: the plan met again in the same turn ends it.
    plan.on_answer(Some(answer(true, None, true)));
    plan.used_up_until = None;
    plan.started(Credential::Plan(Secret::new("sk-ant-oat01-fake-dummy")));
    plan.on_limited(None, now);
    let (end, _) = plan.on_run_end(false, true);
    let RunEnd::Finish(Some(error)) = end else {
        panic!("{end:?}")
    };
    assert_eq!(error.code, codes::USAGE_LIMIT.into());
    // The next turn may switch again.
    plan.turn_started();
    plan.started(Credential::Plan(Secret::new("sk-ant-oat01-fake-dummy")));
    plan.on_limited(None, now);
    assert_eq!(
        plan.on_run_end(false, true),
        (RunEnd::SwitchToKey(Why::Limited), None)
    );

    // After the assumed reset, the plan again.
    let later = now + ASSUMED_RESET + chrono::TimeDelta::minutes(1);
    assert_eq!(
        plan.wanted(later, fwd()),
        Credential::Plan(Secret::new("sk-ant-oat01-fake-dummy"))
    );
    // A change the control plane says clears the limit: the plan works
    // elsewhere, or another one is connected.
    plan.changed();
    plan.on_answer(Some(answer(true, None, true)));
    assert_eq!(
        plan.wanted(now, fwd()),
        Credential::Plan(Secret::new("sk-ant-oat01-fake-dummy"))
    );
    // A change that says the plan is still used up keeps the key.
    plan.started(Credential::Plan(Secret::new("sk-ant-oat01-fake-dummy")));
    plan.turn_started();
    plan.on_limited(None, now);
    plan.changed();
    plan.on_answer(Some(answer(true, Some(now + chrono::TimeDelta::hours(1)), true)));
    assert_eq!(plan.wanted(now, fwd()), key);
}

#[test]
fn a_refused_token_goes_on_on_the_key_in_the_same_turn() {
    let now = Utc::now();
    let mut plan = Plan::default();
    plan.on_answer(Some(answer(true, None, true)));
    plan.started(plan.wanted(now, fwd()));
    assert!(plan.on_auth_failed().is_some());
    assert_eq!(
        plan.on_run_end(false, true),
        (RunEnd::SwitchToKey(Why::Refused), None)
    );
    // The new process starts on the key, without asking first.
    assert_eq!(plan.wanted(now, fwd()), Credential::Key { forwarder: fwd() });
    plan.started(plan.wanted(now, fwd()));
    assert_eq!(plan.mode(), Some(Mode::Key));
}

#[test]
fn a_refused_token_with_no_key_ends_the_turn_and_asks_again() {
    let now = Utc::now();
    let mut plan = Plan::default();
    plan.on_answer(Some(answer(true, None, false)));
    plan.started(plan.wanted(now, fwd()));
    assert_eq!(
        plan.on_auth_failed().map(|r| r.status),
        Some(ClaudePlanReportStatus::Refused)
    );
    let (end, _) = plan.on_run_end(false, true);
    let RunEnd::Finish(Some(error)) = end else {
        panic!()
    };
    assert_eq!(error.code, codes::MODEL_ACCOUNT_MISSING.into());
    assert_eq!(plan.before_run(now, fwd(), false), BeforeRun::Ask);
    // The control plane no longer gives a token: the key.
    plan.on_answer(Some(answer(false, None, true)));
    assert_eq!(plan.before_run(now, fwd(), true), BeforeRun::Restart);
}

#[test]
fn a_changed_plan_is_asked_again_and_a_new_token_restarts() {
    let now = Utc::now();
    let mut plan = Plan::default();
    plan.on_answer(Some(answer(true, None, false)));
    plan.started(plan.wanted(now, fwd()));
    plan.changed();
    assert_eq!(plan.before_run(now, fwd(), false), BeforeRun::Ask);
    plan.on_answer(Some(answer(true, None, false)));
    assert_eq!(plan.before_run(now, fwd(), true), BeforeRun::Go);
    plan.on_answer(Some(ClaudePlanGetResult {
        token: Some(Secret::new("sk-ant-oat01-fake-other")),
        resets_at: None,
        user_key: false,
        connected_at: Some(connected() + chrono::TimeDelta::days(1)),
    }));
    assert_eq!(plan.before_run(now, fwd(), true), BeforeRun::Restart);
    // A failed ask keeps the last answer.
    plan.on_answer(None);
    assert_eq!(plan.before_run(now, fwd(), true), BeforeRun::Restart);
}
