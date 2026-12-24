//! What a run of the check found, step by step, and how it is printed.

use std::fmt;
use std::time::Duration;

/// How a step ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// It did what the contract says.
    Pass,
    /// Everything it could check passed, but these points were not checked
    /// (printed `PART`). Still a pass: [`CheckReport::passed`] holds, and
    /// [`CheckReport::fully_checked`] does not.
    Partial(Vec<String>),
    /// It did not; the reason.
    Fail(String),
    /// It could not be checked; the reason.
    Skip(String),
}

/// One step's result.
#[derive(Debug, Clone)]
pub struct StepReport {
    /// 1 to 13.
    pub number: u8,
    /// What the step checks.
    pub title: &'static str,
    /// How it ended.
    pub outcome: Outcome,
    /// What it observed along the way.
    pub notes: Vec<String>,
    /// How long it took.
    pub elapsed: Duration,
}

/// A `hello` the check saw, as far as the steps care.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenHello {
    /// The daemon process's `boot_id`.
    pub boot_id: String,
    /// `fresh`, `resumed` or `restarted`.
    pub start: String,
}

/// The times step 13 prints.
#[derive(Debug, Clone, Default)]
pub struct Timings {
    /// From the first `create` call to the daemon's first `hello`.
    pub create_to_hello: Option<Duration>,
    /// The `pause` call.
    pub pause: Option<Duration>,
    /// From `resume` of the paused machine to the daemon's `hello`.
    pub resume_to_hello: Option<Duration>,
    /// From `resume` of the stopped machine to the new daemon's `hello`.
    pub restart_to_hello: Option<Duration>,
}

/// What a run found.
#[derive(Debug, Clone, Default)]
pub struct CheckReport {
    /// Every step, in order.
    pub steps: Vec<StepReport>,
    /// Step 13's times.
    pub timings: Timings,
    /// The first daemon's `hello` (step 5).
    pub first_hello: Option<SeenHello>,
    /// The `hello` after resuming the paused machine (step 8).
    pub resumed_hello: Option<SeenHello>,
    /// The `hello` after resuming the stopped machine (step 9).
    pub restarted_hello: Option<SeenHello>,
}

impl CheckReport {
    /// True when no step failed. Steps that passed only in part count.
    pub fn passed(&self) -> bool {
        !self.steps.iter().any(|s| matches!(s.outcome, Outcome::Fail(_)))
    }

    /// True when every step passed in full: none failed, none was skipped,
    /// and none left a point unchecked.
    pub fn fully_checked(&self) -> bool {
        !self.steps.is_empty() && self.steps.iter().all(|s| s.outcome == Outcome::Pass)
    }

    /// Every point not checked, as `step N: what`: those of `Partial`
    /// steps and every skipped step.
    pub fn not_checked(&self) -> Vec<String> {
        let mut points = Vec::new();
        for step in &self.steps {
            match &step.outcome {
                Outcome::Partial(list) => {
                    points.extend(list.iter().map(|p| format!("step {}: {p}", step.number)));
                }
                Outcome::Skip(reason) => points.push(format!("step {} skipped: {reason}", step.number)),
                Outcome::Pass | Outcome::Fail(_) => {}
            }
        }
        points
    }

    /// The last line of a run: `PASS`, `PASS with N points not checked`
    /// followed by them, or `FAIL`.
    pub fn verdict(&self) -> String {
        if !self.passed() {
            return "FAIL".to_owned();
        }
        let points = self.not_checked();
        if points.is_empty() {
            return "PASS".to_owned();
        }
        let mut line = format!(
            "PASS with {} point{} not checked:",
            points.len(),
            if points.len() == 1 { "" } else { "s" }
        );
        for point in points {
            line.push_str("\n  ");
            line.push_str(&point);
        }
        line
    }

    /// The report of step `number`.
    pub fn step(&self, number: u8) -> Option<&StepReport> {
        self.steps.iter().find(|s| s.number == number)
    }
}

impl fmt::Display for StepReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let partial;
        let (word, reason) = match &self.outcome {
            Outcome::Pass => ("PASS", None),
            Outcome::Partial(points) => {
                partial = format!("not checked: {}", points.join("; "));
                ("PART", Some(&partial))
            }
            Outcome::Fail(r) => ("FAIL", Some(r)),
            Outcome::Skip(r) => ("SKIP", Some(r)),
        };
        write!(
            f,
            "{word} {:>2} {} ({})",
            self.number,
            self.title,
            secs(self.elapsed)
        )?;
        if let Some(reason) = reason {
            write!(f, ": {reason}")?;
        }
        for note in &self.notes {
            write!(f, "\n        {note}")?;
        }
        Ok(())
    }
}

impl fmt::Display for Timings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let t = |d: Option<Duration>| d.map_or_else(|| "not measured".to_owned(), secs);
        write!(
            f,
            "create to hello {}; pause {}; resume to hello {}; resume after stop to hello {}",
            t(self.create_to_hello),
            t(self.pause),
            t(self.resume_to_hello),
            t(self.restart_to_hello)
        )
    }
}

impl fmt::Display for CheckReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for step in &self.steps {
            writeln!(f, "{step}")?;
        }
        write!(f, "timings: {}", self.timings)
    }
}

pub(crate) fn secs(d: Duration) -> String {
    format!("{:.2}s", d.as_secs_f64())
}
