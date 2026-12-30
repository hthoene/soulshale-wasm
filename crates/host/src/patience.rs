//! How long a tick waits for a guest that is busy outside the ticks (a background task that
//! sleeps, or waits for the server). The guest cannot run meanwhile: it has one memory, which the
//! task may have half changed. So the tick waits [`MOST`] in [`WINDOW`], and then what it wanted
//! from the guest fails: an event is cancelled or waits in the guest's [`crate::backlog`], a command
//! says so, a task runs later. What must not fail ([`Late::Waits`]) waits until the guest is free.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::domain::Domain;
use crate::engine::epoch;
use crate::guest::Guest;

/// The most epochs (milliseconds) ticks wait for a guest in one [`WINDOW`].
const MOST: u64 = 250;
const WINDOW: u64 = 5000;
/// A call that is shorter than this is no reason to fail: the guest is free again soon.
const SHORT: u64 = 50;

/// What becomes of a callback whose guest is busy for too long.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Late {
    /// It waits until the guest is free.
    Waits,
    /// It fails, and its caller learns that.
    Fails,
    /// It is a call of a function of the guest and fails as [`Late::Fails`]. Outside the ticks a
    /// guest that is going to be removed takes none ([`Guest::takes_calls`]).
    Function,
    /// An event of this kind.
    Event(u32),
    /// A chat message on a chat thread of the server: it waits, and no tick waits for it.
    Beside,
}

impl Late {
    /// Whether the callback of `guest` may fail.
    pub fn may_fail(self, guest: &Guest) -> bool {
        match self {
            Late::Waits | Late::Beside => false,
            Late::Fails | Late::Function => true,
            Late::Event(kind) => crate::guard::may_miss(kind) || guest.kept.contains(&kind),
        }
    }

    /// Whether it is an event the server fires on a thread of its own, beside the ticks.
    pub fn beside_ticks(self) -> bool {
        self == Late::Beside
            || matches!(self, Late::Event(kind) if crate::guard::BESIDE_TICKS.contains(&kind))
    }
}

/// What the ticks waited for a guest in the running window.
#[derive(Debug, Default)]
pub struct Patience(Mutex<Spent>);

#[derive(Debug, Default)]
struct Spent {
    /// The epoch the window began at.
    began: u64,
    epochs: u64,
}

impl Patience {
    /// The epochs that are left at `now`.
    fn left(&self, now: u64) -> u64 {
        let mut spent = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if now.saturating_sub(spent.began) >= WINDOW {
            *spent = Spent {
                began: now,
                epochs: 0,
            };
        }
        MOST.saturating_sub(spent.epochs)
    }

    fn spend(&self, epochs: u64) {
        let mut spent = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        spent.epochs = spent.epochs.saturating_add(epochs);
    }
}

/// The end of one wait for a guest's domain.
#[derive(Debug)]
pub struct Limit {
    /// The epoch it began at.
    start: u64,
    left: u64,
}

impl Limit {
    /// The epoch from which the wait counts while the domain is held `since` an epoch.
    fn counts_from(&self, since: u64) -> u64 {
        self.start.max(since.saturating_add(SHORT))
    }

    /// Whether it is over while the domain is held `since` an epoch.
    pub fn is_over(&self, since: u64) -> bool {
        epoch() >= self.counts_from(since).saturating_add(self.left)
    }
}

/// The domains somebody waits for with a limit, and how many they are.
static LIMITED: Mutex<Vec<Arc<Domain>>> = Mutex::new(Vec::new());
static WAITING: AtomicUsize = AtomicUsize::new(0);

/// How often the threads of [`LIMITED`] look whether their wait is over, in epochs.
const LOOK: u64 = 5;

/// Runs `wait`, which waits for `domain` with the limit it gets.
pub fn limited<R>(domain: &Arc<Domain>, patience: &Patience, wait: impl FnOnce(Limit) -> R) -> R {
    struct Listed<'a>(&'a Arc<Domain>);
    impl Drop for Listed<'_> {
        fn drop(&mut self) {
            let mut list = LIMITED.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(at) = list.iter().position(|d| Arc::ptr_eq(d, self.0)) {
                list.swap_remove(at);
            }
            WAITING.fetch_sub(1, Ordering::Relaxed);
        }
    }
    let start = epoch();
    let limit = Limit {
        start,
        left: patience.left(start),
    };
    let from = limit.counts_from(domain.since());
    LIMITED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(Arc::clone(domain));
    WAITING.fetch_add(1, Ordering::Relaxed);
    let listed = Listed(domain);
    let r = wait(limit);
    drop(listed);
    patience.spend(epoch().saturating_sub(from));
    r
}

/// Lets the threads that wait with a limit look at it; the thread that counts the epochs calls
/// this at each one.
pub fn tick(now: u64) {
    if WAITING.load(Ordering::Relaxed) == 0 || !now.is_multiple_of(LOOK) {
        return;
    }
    let list = LIMITED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    for domain in list {
        domain.look();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_wait_so_long_in_a_window() {
        let patience = Patience::default();
        assert_eq!(patience.left(WINDOW), MOST);
        patience.spend(100);
        assert_eq!(patience.left(WINDOW + 1000), MOST - 100);
        patience.spend(1000);
        assert_eq!(patience.left(2 * WINDOW - 1), 0);
        assert_eq!(patience.left(2 * WINDOW), MOST);
        // A call that just began gets a moment also when nothing is left.
        let limit = Limit { start: 0, left: 0 };
        assert!(!limit.is_over(epoch() + 1));
    }
}
