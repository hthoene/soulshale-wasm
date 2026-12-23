//! Domains: the locks guest calls run under (design §2.3). A shared guest runs in the shared
//! domain `S`; a per-owner guest's instance runs in its owner's domain `O(w)`. A thread takes
//! the domain of its callback's owner first (once, at its outermost guest call; nested calls
//! reuse it, because host calls never cross owners), then `S`. With this one order there is no
//! cycle between domains. Every domain is re-entrant on its thread. Debug builds check the order.
//!
//! A guest call holds its domains while it waits for the host: for another world, or for the lock
//! of a serialized plugin. So a held domain is waited for through the server
//! ([`crate::server_wait`]), which knows those waits and ends every cycle with them.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, RwLock};
use std::time::Instant;

use crate::server_wait::{self, NoLock, Wait};

/// An owner whose domain a thread holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum OwnerKey {
    /// A world, by index.
    World(u32),
    /// The global owner (also background threads and callbacks without a context).
    Global,
}

/// What an outermost guest call takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hold {
    /// One owner's domain.
    Owner(OwnerKey),
    /// Every world's domain and the global one (an exclusive callback).
    Exclusive,
}

/// The layer's own thread ids; the server's never have the highest bit.
static THREADS: AtomicU64 = AtomicU64::new(1 << 63);

thread_local! {
    /// What this thread holds a domain as: the server's id of it, so the server finds the holder.
    static THREAD: u64 =
        server_wait::token().unwrap_or_else(|| THREADS.fetch_add(1, Ordering::Relaxed));
    static CURRENT: Cell<Option<Hold>> = const { Cell::new(None) };
    /// The ranks this thread holds (debug builds check the order).
    static RANKS: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

/// A re-entrant lock with a rank in the lock order. Taking it free or again is one atomic
/// operation; only a thread that has to wait sleeps (and is timed).
#[derive(Debug)]
pub struct Domain {
    #[cfg_attr(
        not(debug_assertions),
        allow(dead_code, reason = "debug builds check the lock order")
    )]
    rank: u64,
    /// The thread that holds it (0: free).
    owner: AtomicU64,
    /// How often its holder took it; only the holder touches it.
    depth: AtomicU32,
    /// Threads sleeping until it is free.
    waiters: AtomicU32,
    sleep: Mutex<()>,
    free: Condvar,
    /// Who holds the shared domain: the guest's child id, 0 for nobody.
    pub holder: AtomicU32,
    /// Nanoseconds threads waited for it.
    pub waited: AtomicU64,
}

impl Domain {
    fn new(rank: u64) -> Domain {
        Domain {
            rank,
            owner: AtomicU64::new(0),
            depth: AtomicU32::new(0),
            waiters: AtomicU32::new(0),
            sleep: Mutex::new(()),
            free: Condvar::new(),
            holder: AtomicU32::new(0),
            waited: AtomicU64::new(0),
        }
    }

    /// Whether this thread holds it.
    pub fn is_mine(&self) -> bool {
        self.owner.load(Ordering::Relaxed) == THREAD.with(|t| *t)
    }

    /// Takes the domain if it is free.
    pub fn try_take(&self) -> bool {
        self.try_take_as(THREAD.with(|t| *t))
    }

    fn try_take_as(&self, me: u64) -> bool {
        self.owner
            .compare_exchange(0, me, Ordering::SeqCst, Ordering::Relaxed)
            .is_ok()
    }

    /// Who holds it, for the server.
    pub fn owner(&self) -> &AtomicU64 {
        &self.owner
    }

    /// Takes the domain (again, on the thread that holds it). While another thread holds it, it
    /// waits as `wait` says.
    pub fn lock(self: &Arc<Self>, wait: &mut Wait<'_>) -> Result<Guard, NoLock> {
        let me = THREAD.with(|t| *t);
        // Only this thread stores its own id, so it sees it whenever it holds the domain.
        if self.owner.load(Ordering::Relaxed) == me {
            self.depth.fetch_add(1, Ordering::Relaxed);
            return Ok(Guard(Arc::clone(self)));
        }
        #[cfg(debug_assertions)]
        RANKS.with_borrow(|r| {
            assert!(
                r.iter().all(|held| *held < self.rank),
                "domain lock order violated: rank {} after {r:?}",
                self.rank
            );
        });
        if !self.try_take_as(me) {
            self.wait(wait)?;
        }
        #[cfg(debug_assertions)]
        RANKS.with_borrow_mut(|r| r.push(self.rank));
        self.depth.store(1, Ordering::Relaxed);
        Ok(Guard(Arc::clone(self)))
    }

    /// Waits until the domain is free and takes it. A waiter counts itself before it tries
    /// again, and the holder frees the domain before it looks for waiters, so a wake-up is
    /// never lost.
    fn wait(&self, wait: &mut Wait<'_>) -> Result<(), NoLock> {
        let start = Instant::now();
        self.waiters.fetch_add(1, Ordering::SeqCst);
        let ended = server_wait::wait(self, wait);
        self.waiters.fetch_sub(1, Ordering::SeqCst);
        // A server before `soulshale.hosting` 1.4 cannot wait for it.
        let ended = ended.unwrap_or_else(|| {
            self.sleep();
            Ok(())
        });
        let waited = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.waited.fetch_add(waited, Ordering::Relaxed);
        ended
    }

    /// Sleeps until the domain is free and takes it.
    fn sleep(&self) {
        let mut sleep = self.sleep.lock().unwrap_or_else(PoisonError::into_inner);
        self.waiters.fetch_add(1, Ordering::SeqCst);
        while !self.try_take() {
            sleep = self
                .free
                .wait(sleep)
                .unwrap_or_else(PoisonError::into_inner);
        }
        self.waiters.fetch_sub(1, Ordering::SeqCst);
    }

    fn unlock(&self) {
        if self.depth.fetch_sub(1, Ordering::Relaxed) != 1 {
            return;
        }
        #[cfg(debug_assertions)]
        RANKS.with_borrow_mut(|r| {
            if let Some(i) = r.iter().rposition(|x| *x == self.rank) {
                r.remove(i);
            }
        });
        self.owner.store(0, Ordering::SeqCst);
        if self.waiters.load(Ordering::SeqCst) > 0 {
            // Taking the sleep lock waits until a waiter that counted itself sleeps.
            drop(self.sleep.lock().unwrap_or_else(PoisonError::into_inner));
            self.free.notify_one();
            server_wait::wake(self);
        }
    }
}

/// A held domain; released on drop.
#[derive(Debug)]
pub struct Guard(Arc<Domain>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.unlock();
    }
}

/// The domains taken by an outermost guest call; released (and the thread's hold cleared) on
/// drop.
#[derive(Debug)]
pub struct Held {
    _first: Guard,
    _rest: Vec<Guard>,
}

impl Drop for Held {
    fn drop(&mut self) {
        CURRENT.with(|c| c.set(None));
    }
}

/// Every domain.
#[derive(Debug)]
pub struct Domains {
    worlds: RwLock<Vec<Arc<Domain>>>,
    global: Arc<Domain>,
    /// The shared domain `S`.
    pub shared: Arc<Domain>,
}

impl Default for Domains {
    fn default() -> Self {
        Domains {
            worlds: RwLock::new(Vec::new()),
            global: Arc::new(Domain::new(u64::MAX - 1)),
            shared: Arc::new(Domain::new(u64::MAX)),
        }
    }
}

impl Domains {
    /// The domain of an owner.
    pub fn owner(&self, key: OwnerKey) -> Arc<Domain> {
        let OwnerKey::World(index) = key else {
            return Arc::clone(&self.global);
        };
        let i = index as usize;
        if let Some(d) = self
            .worlds
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(i)
        {
            return Arc::clone(d);
        }
        let mut worlds = self.worlds.write().unwrap_or_else(PoisonError::into_inner);
        while worlds.len() <= i {
            let rank = worlds.len() as u64;
            worlds.push(Arc::new(Domain::new(rank)));
        }
        Arc::clone(&worlds[i])
    }

    /// Takes what an outermost call holds; a wait goes as `wait` says.
    pub fn enter(&self, hold: Hold, wait: &mut Wait<'_>) -> Result<Held, NoLock> {
        let held = match hold {
            Hold::Owner(key) => Held {
                _first: self.owner(key).lock(wait)?,
                _rest: Vec::new(),
            },
            Hold::Exclusive => {
                let worlds: Vec<Arc<Domain>> = self
                    .worlds
                    .read()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                // The worlds first, then the global one: the lock order.
                let rest = worlds
                    .iter()
                    .map(|d| d.lock(wait))
                    .collect::<Result<_, _>>()?;
                let global = self.global.lock(wait)?;
                Held {
                    _first: global,
                    _rest: rest,
                }
            }
        };
        CURRENT.with(|c| c.set(Some(hold)));
        Ok(held)
    }

    /// The time threads waited for each domain, in nanoseconds: the shared one and all
    /// owners'.
    pub fn waited(&self) -> (u64, u64) {
        let owners: u64 = self
            .worlds
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|d| d.waited.load(Ordering::Relaxed))
            .sum::<u64>()
            + self.global.waited.load(Ordering::Relaxed);
        (self.shared.waited.load(Ordering::Relaxed), owners)
    }
}

/// What the calling thread holds, if it runs inside a guest call.
pub fn current() -> Option<Hold> {
    CURRENT.with(Cell::get)
}

/// Runs `f`, a call of a waiting thread that holds (or waits for) `hold`, on this thread.
pub fn on_behalf<R>(hold: Hold, f: impl FnOnce() -> R) -> R {
    struct Back(Option<Hold>);
    impl Drop for Back {
        fn drop(&mut self) {
            CURRENT.with(|c| c.set(self.0));
        }
    }
    let _back = Back(CURRENT.with(|c| c.replace(Some(hold))));
    f()
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "a test: a failed step fails it")]
mod tests {
    use super::*;

    #[test]
    fn excludes_other_threads_and_reenters() {
        let domain = Arc::new(Domain::new(0));
        // A read and a write that are not one atomic step: lost updates show a broken lock.
        let count = Arc::new(AtomicU64::new(0));
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let (domain, count) = (Arc::clone(&domain), Arc::clone(&count));
                std::thread::spawn(move || {
                    for _ in 0..20_000 {
                        let mut wait = Wait::new(core::ptr::null_mut());
                        let _outer = domain.lock(&mut wait).expect("no server refuses it");
                        let _inner = domain.lock(&mut wait).expect("it is this thread's");
                        let n = count.load(Ordering::Relaxed);
                        count.store(n + 1, Ordering::Relaxed);
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().expect("a thread panicked");
        }
        assert_eq!(count.load(Ordering::Relaxed), 80_000);
        assert_eq!(domain.owner.load(Ordering::Relaxed), 0, "free again");
    }
}
