//! When capsule writes run (capsule.md, Writing): one at a time, each run
//! to its end; a write asked for while one runs starts when it ends, and
//! several such asks become one write.

/// The writes asked for, with whoever waits for each (`W`: a
/// `capsule.write` request to answer).
#[derive(Debug)]
pub struct Schedule<W> {
    /// The write running, with its waiters.
    running: Option<Vec<W>>,
    /// The next write, asked for and not started, with its waiters.
    pending: Option<Vec<W>>,
    /// The next write must not be skipped: a `repair` asked for it.
    pending_repair: bool,
}

impl<W> Default for Schedule<W> {
    fn default() -> Self {
        Self {
            running: None,
            pending: None,
            pending_repair: false,
        }
    }
}

impl<W> Schedule<W> {
    /// Asks for a write. It joins the next one to start, which then never
    /// skips when `repair` is set.
    pub fn ask(&mut self, waiter: Option<W>, repair: bool) {
        self.pending.get_or_insert_with(Vec::new).extend(waiter);
        self.pending_repair |= repair;
    }

    /// Starts the next write when none runs and one was asked for.
    /// `Some(repair)`: the caller starts it now, and must not skip it when
    /// `repair` is set.
    pub fn next(&mut self) -> Option<bool> {
        if self.running.is_some() {
            return None;
        }
        let waiters = self.pending.take()?;
        self.running = Some(waiters);
        Some(std::mem::take(&mut self.pending_repair))
    }

    /// The running write ended. Returns its waiters, to answer.
    pub fn finished(&mut self) -> Vec<W> {
        self.running.take().unwrap_or_default()
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Every waiter, running or pending, taken out (the connection that
    /// asked is gone).
    pub fn drain_waiters(&mut self) -> Vec<W> {
        let mut all = Vec::new();
        if let Some(w) = self.running.as_mut() {
            all.append(w);
        }
        if let Some(w) = self.pending.as_mut() {
            all.append(w);
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_during_a_write_become_one_more_write() {
        let mut s: Schedule<&str> = Schedule::default();
        s.ask(None, false);
        assert_eq!(s.next(), Some(false), "an idle writer starts at once");
        // Two asks while it runs, one of them a capsule.write.
        s.ask(Some("req-1"), false);
        s.ask(None, false);
        assert_eq!(s.next(), None, "nothing starts beside a running write");
        assert!(s.finished().is_empty(), "nobody waited for the first write");
        assert_eq!(s.next(), Some(false), "one more write");
        assert_eq!(s.next(), None);
        assert_eq!(s.finished(), ["req-1"]);
        assert_eq!(s.next(), None, "and no other");
    }

    #[test]
    fn a_write_asked_while_idle_keeps_its_waiter() {
        let mut s: Schedule<u32> = Schedule::default();
        s.ask(Some(7), false);
        assert!(s.is_pending());
        assert_eq!(s.next(), Some(false));
        assert!(s.is_running());
        assert_eq!(s.finished(), [7]);
        assert!(!s.is_running());
    }

    #[test]
    fn a_repair_joined_to_a_pending_write_makes_it_a_repair() {
        let mut s: Schedule<u32> = Schedule::default();
        s.ask(None, false);
        assert_eq!(s.next(), Some(false));
        s.ask(Some(1), false);
        s.ask(Some(2), true);
        s.ask(None, false);
        s.finished();
        assert_eq!(s.next(), Some(true), "the next write never skips");
        assert_eq!(s.finished(), [1, 2]);
        s.ask(None, false);
        assert_eq!(s.next(), Some(false), "and the one after may again");
    }
}
