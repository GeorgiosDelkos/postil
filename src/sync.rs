//! Locking a mutex whatever a panicked holder did.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Locks `mutex`, taking the value as it is if a thread panicked while holding it. Every
/// mutex of the program is locked with this, so none refuses its later holders after one
/// panic. Why the value a panic left behind can still be used is argued where each mutex
/// is declared, since it depends on what is done under that lock.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
