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
}

impl<W> Default for Schedule<W> {
    fn default() -> Self {
        Self {
            running: None,
            pending: None,
        }
    }
}

impl<W> Schedule<W> {
    /// Asks for a write. It joins the next one to start.
    pub fn ask(&mut self, waiter: Option<W>) {
        self.pending.get_or_insert_with(Vec::new).extend(waiter);
    }

    /// Starts the next write when none runs and one was asked for. `true`:
    /// the caller starts it now.
    pub fn next(&mut self) -> bool {
        if self.running.is_some() {
            return false;
        }
        match self.pending.take() {
            Some(waiters) => {
                self.running = Some(waiters);
                true
            }
            None => false,
        }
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
        s.ask(None);
        assert!(s.next(), "an idle writer starts at once");
        // Two asks while it runs, one of them a capsule.write.
        s.ask(Some("req-1"));
        s.ask(None);
        assert!(!s.next(), "nothing starts beside a running write");
        assert!(s.finished().is_empty(), "nobody waited for the first write");
        assert!(s.next(), "one more write");
        assert!(!s.next());
        assert_eq!(s.finished(), ["req-1"]);
        assert!(!s.next(), "and no other");
    }

    #[test]
    fn a_write_asked_while_idle_keeps_its_waiter() {
        let mut s: Schedule<u32> = Schedule::default();
        s.ask(Some(7));
        assert!(s.is_pending());
        assert!(s.next());
        assert!(s.is_running());
        assert_eq!(s.finished(), [7]);
        assert!(!s.is_running());
    }
}
