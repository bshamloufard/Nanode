//! The sender's queue: one small queue per user, served in turn, so one
//! user (or one of their sandboxes) cannot delay or push out another
//! user's pushes.
//!
//! - A user holds at most `per_user` jobs. A new job about the same thread
//!   and kind as a queued one (the same `apns-collapse-id`) replaces it, as
//!   the device would replace the older push anyway. When the queue is
//!   full, that user's oldest job is dropped.
//! - One job of a user is in flight at a time, so two pushes about one
//!   thread leave in the order they were committed.
//! - A user's jobs start at most once per `interval`, with up to `burst`
//!   at once after a quiet spell (a GCRA rate limit). Jobs held back wait
//!   in the queue, where the rules above decide what is kept.
//!
//! [`Queues`] holds no clock and does no I/O: the sender passes `now`.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::PushKind;

/// One push to make: about `seq` of `thread_id`, to the user's devices but
/// those in `skip`.
#[derive(Debug, Clone)]
pub(super) struct Job {
    pub user_id: Uuid,
    pub thread_id: Uuid,
    pub seq: i64,
    pub kind: PushKind,
    /// Devices in the foreground on the thread when the event committed.
    pub skip: Vec<Uuid>,
}

impl Job {
    /// Whether the two would carry the same `apns-collapse-id`.
    fn collapses_with(&self, other: &Job) -> bool {
        self.thread_id == other.thread_id && self.kind == other.kind
    }
}

/// How much one user may hold and send.
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    /// Jobs queued per user.
    pub per_user: usize,
    /// A user's sustained rate: one job per `interval`.
    pub interval: Duration,
    /// Jobs a user may start at once after a quiet spell.
    pub burst: u32,
}

/// What [`Queues::push`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pushed {
    /// Added to the user's queue.
    Queued,
    /// Took the place of a queued job with the same collapse id.
    Replaced,
    /// Added; the user's oldest job was dropped to make room.
    DroppedOldest,
}

/// What [`Queues::next`] found.
#[derive(Debug)]
pub(super) enum Next {
    /// Start this job now.
    Job(Job),
    /// Nothing may start before this moment (a rate limit), unless a job
    /// is pushed or finished first.
    At(Instant),
    /// Nothing may start until a job is pushed or finished.
    Idle,
}

#[derive(Debug)]
struct UserQueue {
    jobs: VecDeque<Job>,
    /// A job of this user is in flight.
    busy: bool,
    /// The rate limit's theoretical arrival time: a job may start once
    /// `now + interval * (burst - 1) >= tat`.
    tat: Instant,
}

/// Every user's queue.
#[derive(Debug)]
pub(super) struct Queues {
    limits: Limits,
    users: HashMap<Uuid, UserQueue>,
    /// Users with queued jobs, in serving order. A user is here exactly
    /// when their queue is not empty.
    turn: VecDeque<Uuid>,
    /// Jobs dropped because their user's queue was full, since start.
    pub dropped: u64,
}

impl Queues {
    pub(super) fn new(limits: Limits) -> Self {
        Self {
            limits: Limits {
                per_user: limits.per_user.max(1),
                interval: limits.interval,
                burst: limits.burst.max(1),
            },
            users: HashMap::new(),
            turn: VecDeque::new(),
            dropped: 0,
        }
    }

    /// Queue `job` for its user.
    pub(super) fn push(&mut self, job: Job, now: Instant) -> Pushed {
        let user = job.user_id;
        let q = self.users.entry(user).or_insert_with(|| UserQueue {
            jobs: VecDeque::new(),
            busy: false,
            tat: now,
        });
        if q.jobs.is_empty() {
            self.turn.push_back(user);
        }
        let mut pushed = Pushed::Queued;
        if let Some(at) = q.jobs.iter().position(|j| j.collapses_with(&job)) {
            q.jobs.remove(at);
            pushed = Pushed::Replaced;
        }
        // At the back: the queue stays in the order events committed.
        q.jobs.push_back(job);
        if q.jobs.len() > self.limits.per_user {
            q.jobs.pop_front();
            self.dropped += 1;
            pushed = Pushed::DroppedOldest;
        }
        pushed
    }

    /// The next job to start, taking users in turn: one not already in
    /// flight and within their rate. The job's user is then in flight until
    /// [`Queues::done`].
    pub(super) fn next(&mut self, now: Instant) -> Next {
        let slack = self.limits.interval * (self.limits.burst - 1);
        let mut wake: Option<Instant> = None;
        for _ in 0..self.turn.len() {
            let Some(user) = self.turn.pop_front() else { break };
            let Some(q) = self.users.get_mut(&user) else {
                continue;
            };
            if q.jobs.is_empty() {
                continue;
            }
            if q.busy {
                self.turn.push_back(user);
                continue;
            }
            let allowed = q.tat.checked_sub(slack).unwrap_or(now);
            if allowed > now {
                wake = Some(wake.map_or(allowed, |w| w.min(allowed)));
                self.turn.push_back(user);
                continue;
            }
            q.tat = q.tat.max(now) + self.limits.interval;
            q.busy = true;
            let job = q.jobs.pop_front();
            if !q.jobs.is_empty() {
                self.turn.push_back(user);
            }
            self.forget_idle(now);
            if let Some(job) = job {
                return Next::Job(job);
            }
        }
        wake.map_or(Next::Idle, Next::At)
    }

    /// The job of `user` that [`Queues::next`] gave out is finished.
    pub(super) fn done(&mut self, user: Uuid, now: Instant) {
        if let Some(q) = self.users.get_mut(&user) {
            q.busy = false;
        }
        self.forget_idle(now);
    }

    /// Drop the state of users with nothing queued, nothing in flight, and
    /// a rate limit back at its full burst: a new entry would be the same.
    fn forget_idle(&mut self, now: Instant) {
        self.users
            .retain(|_, q| !q.jobs.is_empty() || q.busy || q.tat > now);
    }

    /// Jobs queued for `user` (tests).
    #[cfg(test)]
    fn queued(&self, user: Uuid) -> Vec<i64> {
        self.users
            .get(&user)
            .map(|q| q.jobs.iter().map(|j| j.seq).collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits {
        per_user: 32,
        interval: Duration::from_secs(1),
        burst: 5,
    };

    fn job(user: Uuid, thread: Uuid, seq: i64) -> Job {
        Job {
            user_id: user,
            thread_id: thread,
            seq,
            kind: PushKind::TurnDone,
            skip: Vec::new(),
        }
    }

    fn take(q: &mut Queues, now: Instant) -> Job {
        match q.next(now) {
            Next::Job(j) => j,
            other => panic!("expected a job, got {other:?}"),
        }
    }

    #[test]
    fn a_full_queue_drops_only_that_users_oldest() {
        let now = Instant::now();
        let mut q = Queues::new(LIMITS);
        let (flooder, other) = (Uuid::new_v4(), Uuid::new_v4());
        q.push(job(other, Uuid::new_v4(), 1), now);
        for seq in 1..=40 {
            let pushed = q.push(job(flooder, Uuid::new_v4(), seq), now);
            assert_eq!(
                pushed == Pushed::DroppedOldest,
                seq > 32,
                "push {seq}: {pushed:?}"
            );
        }
        assert_eq!(q.dropped, 8);
        assert_eq!(q.queued(flooder), (9..=40).collect::<Vec<_>>());
        assert_eq!(q.queued(other), [1]);
        // The other user is served first: they were waiting first.
        assert_eq!(take(&mut q, now).user_id, other);
    }

    #[test]
    fn the_same_thread_and_kind_replaces_the_queued_job() {
        let now = Instant::now();
        let mut q = Queues::new(LIMITS);
        let (user, a, b) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        assert_eq!(q.push(job(user, a, 1), now), Pushed::Queued);
        assert_eq!(q.push(job(user, b, 2), now), Pushed::Queued);
        let mut needs_input = job(user, a, 3);
        needs_input.kind = PushKind::NeedsInput;
        assert_eq!(q.push(needs_input, now), Pushed::Queued);
        assert_eq!(q.push(job(user, a, 4), now), Pushed::Replaced);
        // The newest of a collapse id takes the back, in commit order.
        assert_eq!(q.queued(user), [2, 3, 4]);
    }

    #[test]
    fn one_job_per_user_in_flight_and_users_take_turns() {
        let now = Instant::now();
        let mut q = Queues::new(LIMITS);
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        for seq in 1..=3 {
            q.push(job(a, Uuid::new_v4(), seq), now);
        }
        q.push(job(b, Uuid::new_v4(), 10), now);
        q.push(job(b, Uuid::new_v4(), 11), now);

        assert_eq!(take(&mut q, now).seq, 1);
        assert_eq!(take(&mut q, now).seq, 10);
        // Both users are in flight: nothing else starts.
        assert!(matches!(q.next(now), Next::Idle));
        q.done(b, now);
        assert_eq!(take(&mut q, now).seq, 11);
        assert!(matches!(q.next(now), Next::Idle));
        q.done(a, now);
        assert_eq!(take(&mut q, now).seq, 2);
        q.done(a, now);
        q.done(b, now);
        assert_eq!(take(&mut q, now).seq, 3);
        q.done(a, now);
        assert!(matches!(q.next(now), Next::Idle));
    }

    #[test]
    fn a_user_is_held_to_their_rate_after_a_burst() {
        let start = Instant::now();
        let mut q = Queues::new(LIMITS);
        let (user, other) = (Uuid::new_v4(), Uuid::new_v4());
        for seq in 1..=20 {
            q.push(job(user, Uuid::new_v4(), seq), start);
        }
        for seq in 1..=5 {
            assert_eq!(take(&mut q, start).seq, seq);
            q.done(user, start);
        }
        // The burst is spent: the next may start one interval later.
        match q.next(start) {
            Next::At(at) => assert_eq!(at, start + LIMITS.interval),
            other => panic!("expected a wait, got {other:?}"),
        }
        // Another user is not held by it.
        q.push(job(other, Uuid::new_v4(), 100), start);
        assert_eq!(take(&mut q, start).seq, 100);
        q.done(other, start);

        let later = start + LIMITS.interval;
        assert_eq!(take(&mut q, later).seq, 6);
        q.done(user, later);
        assert!(matches!(q.next(later), Next::At(_)));
        // Ten quiet seconds give back the whole burst, not more.
        let quiet = later + LIMITS.interval * 10;
        for seq in 7..=11 {
            assert_eq!(take(&mut q, quiet).seq, seq);
            q.done(user, quiet);
        }
        assert!(matches!(q.next(quiet), Next::At(_)));
    }

    #[test]
    fn idle_users_are_forgotten_once_their_rate_has_recovered() {
        let now = Instant::now();
        let mut q = Queues::new(LIMITS);
        let user = Uuid::new_v4();
        q.push(job(user, Uuid::new_v4(), 1), now);
        take(&mut q, now);
        q.done(user, now);
        assert_eq!(q.users.len(), 1, "kept while its rate is spent");
        q.done(user, now + LIMITS.interval);
        assert!(q.users.is_empty());
        assert!(q.turn.is_empty());
    }
}
