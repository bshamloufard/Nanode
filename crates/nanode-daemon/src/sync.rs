//! Locks. A panic while a lock is held is a bug of its own; it must not
//! also take down everyone who needs the lock later, so a poisoned lock is
//! taken as it is.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Locks `mutex`, poisoned or not.
pub fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
