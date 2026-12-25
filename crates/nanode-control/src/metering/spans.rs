//! A machine's time in spans that a ledger row holds, and what one costs.

use chrono::{DateTime, Datelike as _, TimeZone as _, Utc};

use super::BilledState;

/// What `secs` seconds cost at `micros_per_hour`, to the nearest
/// micro-dollar.
pub fn span_cost(secs: i64, micros_per_hour: i64) -> i64 {
    let c = (i128::from(secs.max(0)) * i128::from(micros_per_hour.max(0)) + 1800) / 3600;
    i64::try_from(c).unwrap_or(i64::MAX)
}

/// The first instant of the calendar month (UTC) holding `at`.
pub fn month_start(at: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(at.year(), at.month(), 1, 0, 0, 0)
        .single()
        .unwrap_or(at)
}

/// The first instant of the calendar month (UTC) after the one holding `at`.
pub fn next_month_start(at: DateTime<Utc>) -> DateTime<Utc> {
    let (y, m) = if at.month() == 12 {
        (at.year() + 1, 1)
    } else {
        (at.year(), at.month() + 1)
    };
    Utc.with_ymd_and_hms(y, m, 1, 0, 0, 0).single().unwrap_or(at)
}

/// One ledger row's worth of a machine's time: `secs` whole seconds from
/// `from`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// Its state.
    pub state: BilledState,
    /// Where it starts.
    pub from: DateTime<Utc>,
    /// Its length.
    pub secs: i64,
}

impl Span {
    /// Where it ends. (The row's `ts` is where it starts.)
    pub fn to(&self) -> DateTime<Utc> {
        self.from + chrono::Duration::seconds(self.secs)
    }
}

/// Cut `[from, to)` in `state` into whole-second spans, split at each
/// start of a calendar month. Returns the spans and where the next span
/// starts: `to` less the fraction of a second not yet counted.
///
/// A span is dated by its start, so no span may start before a month's
/// start and run past it. The span cut at a month's start is rounded up to
/// whole seconds, so it ends at the boundary or less than a second after
/// it, and the next starts there: no time is lost or counted twice, and up
/// to a second of the new month is counted in the old. When rounding up
/// would pass `to`, the span stops short of the boundary and the fraction
/// waits for the next write.
pub fn whole_seconds(
    state: BilledState,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> (Vec<Span>, DateTime<Utc>) {
    let mut spans = Vec::new();
    let mut cur = from;
    if to <= from {
        return (spans, cur);
    }
    let mut boundary = next_month_start(from);
    loop {
        let cut = boundary < to;
        let end = if cut { boundary } else { to };
        let mut secs = (end - cur).num_seconds().max(0);
        let short = cut && cur + chrono::Duration::seconds(secs) < boundary;
        let rounded_up = short && cur + chrono::Duration::seconds(secs + 1) <= to;
        if rounded_up {
            secs += 1;
        }
        if secs > 0 {
            spans.push(Span {
                state,
                from: cur,
                secs,
            });
            cur += chrono::Duration::seconds(secs);
        }
        if !cut || (short && !rounded_up) {
            return (spans, cur);
        }
        boundary = next_month_start(boundary);
    }
}

/// The spans of a machine's billed time from `metered_at` up to `now`:
/// running until `paused_at` (when set), paused from there.
pub fn billed_spans(
    metered_at: DateTime<Utc>,
    paused_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> (Vec<Span>, DateTime<Utc>) {
    match paused_at {
        None => whole_seconds(BilledState::Running, metered_at, now),
        Some(paused) => {
            let (mut spans, cur) = whole_seconds(BilledState::Running, metered_at, paused.min(now));
            let (more, cur) = whole_seconds(BilledState::Paused, cur, now);
            spans.extend(more);
            (spans, cur)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn costs_round_to_the_nearest_micro_dollar() {
        assert_eq!(span_cost(300, 166_464), 13_872);
        assert_eq!(span_cost(1, 864), 0);
        assert_eq!(span_cost(3, 864), 1);
        assert_eq!(span_cost(0, 1_000_000), 0);
        assert_eq!(span_cost(-5, 1_000_000), 0);
    }

    #[test]
    fn spans_are_whole_seconds_and_split_at_months() {
        let (spans, next) = whole_seconds(
            BilledState::Running,
            t("2026-11-30T23:59:00.250Z"),
            t("2026-12-01T00:01:00.900Z"),
        );
        assert_eq!(
            spans,
            vec![
                Span {
                    state: BilledState::Running,
                    from: t("2026-11-30T23:59:00.250Z"),
                    secs: 60
                },
                Span {
                    state: BilledState::Running,
                    from: t("2026-12-01T00:00:00.250Z"),
                    secs: 60
                },
            ]
        );
        assert_eq!(next, t("2026-12-01T00:01:00.250Z"));
        // No span starts before the boundary and runs past it.
        assert!(spans[1].from >= t("2026-12-01T00:00:00Z"));
        // Ending a fraction of a second past the boundary, before the
        // rounded-up span would end: it stops short, and the fraction waits.
        let (spans, next) = whole_seconds(
            BilledState::Running,
            t("2026-11-30T23:59:58.250Z"),
            t("2026-12-01T00:00:00.100Z"),
        );
        assert_eq!(spans.iter().map(|s| s.secs).collect::<Vec<_>>(), vec![1]);
        assert_eq!(next, t("2026-11-30T23:59:59.250Z"));
        let (spans, next) = whole_seconds(BilledState::Running, next, t("2026-12-01T00:00:03Z"));
        assert_eq!(
            spans.iter().map(|s| (s.from, s.secs)).collect::<Vec<_>>(),
            vec![
                (t("2026-11-30T23:59:59.250Z"), 1),
                (t("2026-12-01T00:00:00.250Z"), 2)
            ]
        );
        assert_eq!(next, t("2026-12-01T00:00:02.250Z"));
        // Whole seconds at the boundary are cut exactly there.
        let (spans, _) = whole_seconds(
            BilledState::Running,
            t("2026-11-30T23:58:00Z"),
            t("2026-12-01T00:03:00Z"),
        );
        assert_eq!(
            spans.iter().map(|s| (s.from, s.secs)).collect::<Vec<_>>(),
            vec![(t("2026-11-30T23:58:00Z"), 120), (t("2026-12-01T00:00:00Z"), 180)]
        );
        // Nothing for an empty or backwards span.
        let at = t("2026-12-03T00:00:00Z");
        assert_eq!(whole_seconds(BilledState::Paused, at, at), (vec![], at));
        assert_eq!(
            whole_seconds(BilledState::Paused, at, at - chrono::Duration::seconds(5)),
            (vec![], at)
        );
        // A year boundary.
        let (spans, _) = whole_seconds(
            BilledState::Paused,
            t("2026-12-31T23:00:00Z"),
            t("2027-01-01T01:00:00Z"),
        );
        assert_eq!(spans.iter().map(|s| s.secs).collect::<Vec<_>>(), vec![3600, 3600]);
    }

    #[test]
    fn a_paused_machine_is_running_until_paused_at() {
        let (spans, next) = billed_spans(
            t("2026-12-03T00:00:00Z"),
            Some(t("2026-12-03T00:10:00Z")),
            t("2026-12-03T01:00:00Z"),
        );
        assert_eq!(
            spans.iter().map(|s| (s.state, s.secs)).collect::<Vec<_>>(),
            vec![(BilledState::Running, 600), (BilledState::Paused, 3000)]
        );
        assert_eq!(next, t("2026-12-03T01:00:00Z"));
    }

    #[test]
    fn month_bounds() {
        assert_eq!(month_start(t("2026-12-03T05:00:00Z")), t("2026-12-01T00:00:00Z"));
        assert_eq!(
            next_month_start(t("2026-12-03T05:00:00Z")),
            t("2027-01-01T00:00:00Z")
        );
        assert_eq!(
            next_month_start(t("2026-02-01T00:00:00Z")),
            t("2026-03-01T00:00:00Z")
        );
    }
}
