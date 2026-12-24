//! Waiting in tests for something that happens in its own time.
//!
//! A test waits for a condition, with a limit that only stops a broken run
//! from hanging and words that say what never happened. It does not sleep
//! for as long as something is thought to take.

use std::fmt::Debug;
use std::time::Duration;

use tokio::time::Instant;

/// How often a condition is looked at.
const POLL: Duration = Duration::from_millis(20);

/// Waits until `check` holds; panics, naming `what`, when it does not
/// within `limit`.
#[track_caller]
pub fn eventually(
    what: &str,
    limit: Duration,
    mut check: impl AsyncFnMut() -> bool,
) -> impl Future<Output = ()> {
    let caller = std::panic::Location::caller();
    async move {
        let deadline = Instant::now() + limit;
        while !check().await {
            assert!(
                Instant::now() < deadline,
                "never happened within {limit:?}: {what} ({caller})"
            );
            tokio::time::sleep(POLL).await;
        }
    }
}

/// Waits until `check` gives a value and returns it. `Err` says what there
/// was instead; the last of them is in the panic after `limit`.
#[track_caller]
pub fn eventually_ok<T, E: Debug>(
    what: &str,
    limit: Duration,
    mut check: impl AsyncFnMut() -> Result<T, E>,
) -> impl Future<Output = T> {
    let caller = std::panic::Location::caller();
    async move {
        let deadline = Instant::now() + limit;
        loop {
            match check().await {
                Ok(value) => return value,
                Err(seen) => assert!(
                    Instant::now() < deadline,
                    "never happened within {limit:?}: {what} ({caller}); last seen: {seen:?}"
                ),
            }
            tokio::time::sleep(POLL).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_condition_is_looked_at_until_it_holds() {
        let mut looks = 0;
        eventually("the third look", Duration::from_secs(1), async || {
            looks += 1;
            looks == 3
        })
        .await;
        assert_eq!(looks, 3);
    }

    #[tokio::test]
    #[should_panic(expected = "never happened within 50ms: a value")]
    async fn what_never_happens_is_named_with_what_was_seen() {
        eventually_ok("a value", Duration::from_millis(50), async || {
            Err::<(), _>("nothing yet")
        })
        .await;
    }
}
