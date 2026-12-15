//! Bounded concurrent connections (epic #288, TTY-5 #293).

use std::sync::atomic::{AtomicUsize, Ordering};

/// Maximum concurrent host connections the agent serves.
pub const MAX_CONNECTIONS: usize = 64;

/// Message sent (as a v1 `error` event) to a connection refused by the limit.
pub const BUSY_MESSAGE: &str = "exec agent busy: too many connections";

/// A counting limit on concurrently served connections.
pub struct ConnLimit {
    max: usize,
    active: AtomicUsize,
}

impl ConnLimit {
    pub const fn new(max: usize) -> Self {
        Self {
            max,
            active: AtomicUsize::new(0),
        }
    }

    /// Take a slot, or `None` when `max` connections are already active. The
    /// slot is released when the guard drops.
    pub fn try_acquire(&'static self) -> Option<ConnGuard> {
        let mut cur = self.active.load(Ordering::Acquire);
        loop {
            if cur >= self.max {
                return None;
            }
            match self.active.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(ConnGuard(self)),
                Err(actual) => cur = actual,
            }
        }
    }

    /// Connections currently holding a slot.
    #[allow(dead_code)]
    pub fn active(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }
}

/// A held connection slot.
pub struct ConnGuard(&'static ConnLimit);

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conn_limit_caps_and_releases() {
        let limit: &'static ConnLimit = Box::leak(Box::new(ConnLimit::new(MAX_CONNECTIONS)));
        let mut held: Vec<ConnGuard> = (0..MAX_CONNECTIONS)
            .map(|_| limit.try_acquire().expect("slot"))
            .collect();
        assert!(
            limit.try_acquire().is_none(),
            "65th connection must be refused"
        );
        held.pop();
        assert_eq!(limit.active(), MAX_CONNECTIONS - 1);
        let again = limit.try_acquire();
        assert!(again.is_some());
        drop(again);
        drop(held);
        assert_eq!(limit.active(), 0);
    }
}
