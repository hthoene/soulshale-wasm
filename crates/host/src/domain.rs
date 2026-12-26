//! Domains: the locks guest calls run under (design §2.3). Every guest has a domain `G` for its
//! main instance (a shared guest's only one, a per-owner guest's global one); a per-owner guest's
//! instance of a world runs in the world's domain `O(w)`. A tick takes the domain of its
//! callback's owner first (once, at its outermost guest call; nested calls reuse it, because host
//! calls never cross owners), then for shared guests the shared domain `S`, then `G`. `S` lets the
//! ticks into shared guests one after another, so two of them never wait for each other's guest.
//! Every domain is re-entrant on its thread. Debug builds check the order of `O` and `S`.
//!
//! A call outside the ticks ([`Hold::Apart`]: a background task) and all calls in it take only
//! `G`, so a task that waits holds up nobody but its own guest. A tick that needs that guest waits
//! only so long ([`crate::patience`]).
//!
//! A guest call holds its domains while it waits for the host: for another world, or for the lock
//! of a serialized plugin. So a held domain is waited for through the server
//! ([`crate::server_wait`]), which knows those waits and ends every cycle with them.
//!
//! A free domain goes to the thread whose turn it is ([`Waiter::before`]): ticks before background
//! threads, each kind in the order they came. A background thread that waited [`OVERDUE`] goes
//! before the ticks, so it never starves, but only [`LET_BY`] of them before the same tick: with
//! many threads there is always one that is overdue. The order is a courtesy, not a right: a waiter
//! that does not take the free domain within [`GIVE_UP`] (it is lending its world to somebody, who
//! may need this very domain) is passed over, so the order never makes two threads wait for each
//! other.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant};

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
    /// None: the call is outside the ticks (a background thread, a callback without a context).
    Apart,
}

/// How long a background thread lets ticks go first.
const OVERDUE: Duration = Duration::from_millis(500);
/// How many background threads that are overdue go before a tick that waits already.
const LET_BY: u32 = 1;
/// How long threads of one kind may take the domain before one that waits: handing it to a
/// sleeping thread after every short call would cost more than the calls.
const PATIENCE: Duration = Duration::from_micros(500);
/// How long a free domain is left to the thread whose turn it is.
const GIVE_UP: Duration = Duration::from_millis(1);
/// How often a thread looks whether it may take a free domain that is another one's turn.
const LOOK: Duration = Duration::from_micros(50);

/// A thread that waits for a domain, or wants to take it now.
#[derive(Clone, Copy, Debug)]
struct Waiter {
    thread: u64,
    /// Whether a tick waits with it.
    ticks: bool,
    since: Instant,
    /// How many background threads took the domain while this tick waited.
    let_by: u32,
}

impl Waiter {
    /// When its turn is.
    fn due(&self) -> Instant {
        if self.ticks {
            self.since
        } else {
            self.since + OVERDUE
        }
    }

    /// Whether it goes before `other` at `now`. Of all waiters the one due first goes before
    /// every other and none before it, so there is always one that may take the domain. If a tick
    /// let enough go by, that is the oldest tick: it let by at least as many as the younger ones.
    fn before(&self, other: &Waiter, now: Instant) -> bool {
        if self.ticks != other.ticks {
            let tick = if self.ticks { self } else { other };
            if tick.let_by >= LET_BY {
                return self.ticks;
            }
        }
        self.due() < other.due()
            && ((self.ticks && !other.ticks) || now.duration_since(self.since) >= PATIENCE)
    }
}

/// What a try to take a domain found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Try {
    /// It is this thread's now.
    Taken,
    /// Another thread holds it.
    Held,
    /// It is free, but another waiter's turn.
    NotYet,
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
    rank: Option<u64>,
    /// The thread that holds it (0: free).
    owner: AtomicU64,
    /// The epoch its holder took it at.
    since: AtomicU64,
    /// How often its holder took it; only the holder touches it.
    depth: AtomicU32,
    /// How many threads wait for it: the length of `queue`, read without its lock.
    waiters: AtomicU32,
    queue: Mutex<Queue>,
    free: Condvar,
    /// Who holds the shared domain: the guest's child id, 0 for nobody.
    pub holder: AtomicU32,
    /// Nanoseconds threads waited for it.
    pub waited: AtomicU64,
}

/// The threads that wait for a domain.
#[derive(Debug, Default)]
struct Queue {
    waiting: Vec<Waiter>,
    /// When it last became free while somebody waited.
    freed: Option<Instant>,
}

impl Domain {
    fn new(rank: Option<u64>) -> Domain {
        Domain {
            rank,
            owner: AtomicU64::new(0),
            since: AtomicU64::new(0),
            depth: AtomicU32::new(0),
            waiters: AtomicU32::new(0),
            queue: Mutex::default(),
            free: Condvar::new(),
            holder: AtomicU32::new(0),
            waited: AtomicU64::new(0),
        }
    }

    /// The domain of a guest's main instance: it has no place in the lock order.
    pub fn of_guest() -> Arc<Domain> {
        Arc::new(Domain::new(None))
    }

    /// Whether another thread holds it now.
    pub fn is_others(&self) -> bool {
        // In one order with the questions of `crate::joins`.
        let owner = self.owner.load(Ordering::SeqCst);
        owner != 0 && owner != THREAD.with(|t| *t)
    }

    /// The epoch its holder took it at.
    pub fn since(&self) -> u64 {
        self.since.load(Ordering::Relaxed)
    }

    /// Whether this thread holds it.
    pub fn is_mine(&self) -> bool {
        self.owner.load(Ordering::Relaxed) == THREAD.with(|t| *t)
    }

    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take_free(&self, me: u64) -> bool {
        self.owner
            .compare_exchange(0, me, Ordering::SeqCst, Ordering::Relaxed)
            .is_ok()
    }

    /// Takes the domain for `me` if it is free and no other waiter's turn.
    fn try_as(&self, me: &Waiter) -> Try {
        if self.owner.load(Ordering::SeqCst) != 0 {
            return Try::Held;
        }
        if self.waiters.load(Ordering::SeqCst) > 0 {
            let now = Instant::now();
            let mut queue = self.queue();
            let mine = |w: &&Waiter| w.thread == me.thread && w.since == me.since;
            // With what it let by since it waits.
            let me = &queue.waiting.iter().find(mine).copied().unwrap_or(*me);
            let passed_over = queue
                .freed
                .is_some_and(|at| now.duration_since(at) >= GIVE_UP);
            let mut others = queue.waiting.iter().filter(|w| w.thread != me.thread);
            if !passed_over && others.any(|w| w.before(me, now)) {
                return Try::NotYet;
            }
            // Under the queue's lock, so every tick that waits counts it.
            if !self.take_free(me.thread) {
                return Try::Held;
            }
            if !me.ticks {
                for tick in queue.waiting.iter_mut().filter(|w| w.ticks) {
                    tick.let_by += 1;
                }
            }
            return Try::Taken;
        }
        if self.take_free(me.thread) {
            Try::Taken
        } else {
            Try::Held
        }
    }

    /// Tries again to take it, on the thread that waits as `me`.
    pub fn retry(&self, me: &Turn) -> Try {
        self.try_as(&me.0)
    }

    /// Takes the domain (again, on the thread that holds it) if nobody holds it or waits for it.
    pub fn try_lock(self: &Arc<Self>) -> Option<Guard> {
        let me = THREAD.with(|t| *t);
        if self.owner.load(Ordering::Relaxed) == me {
            self.depth.fetch_add(1, Ordering::Relaxed);
            return Some(Guard(Arc::clone(self)));
        }
        if self.waiters.load(Ordering::SeqCst) > 0 || !self.take_free(me) {
            return None;
        }
        Some(self.taken())
    }

    /// The guard of this thread's first hold.
    fn taken(self: &Arc<Self>) -> Guard {
        #[cfg(debug_assertions)]
        if let Some(rank) = self.rank {
            RANKS.with_borrow_mut(|r| r.push(rank));
        }
        self.since.store(crate::engine::epoch(), Ordering::Relaxed);
        self.depth.store(1, Ordering::Relaxed);
        Guard(Arc::clone(self))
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
        if let Some(rank) = self.rank {
            RANKS.with_borrow(|r| {
                assert!(
                    r.iter().all(|held| *held < rank),
                    "domain lock order violated: rank {rank} after {r:?}"
                );
            });
        }
        // Free and nobody waits: without a look at the clock or the context.
        let free = self.waiters.load(Ordering::SeqCst) == 0 && self.take_free(me);
        if !free {
            self.wait(me, wait)?;
        }
        Ok(self.taken())
    }

    /// Waits until the domain is free and this thread's turn, and takes it. A waiter counts
    /// itself before it tries again, and the holder frees the domain before it looks for
    /// waiters, so a wake-up is never lost.
    fn wait(&self, thread: u64, wait: &mut Wait<'_>) -> Result<(), NoLock> {
        let ticks = wait.ticks();
        let mut queue = self.queue();
        // Under the queue's lock: the older of two is in the queue first.
        let me = Turn(Waiter {
            thread,
            ticks,
            since: Instant::now(),
            let_by: 0,
        });
        queue.waiting.push(me.0);
        self.waiters.fetch_add(1, Ordering::SeqCst);
        drop(queue);
        let ended = self.wait_as(&me, wait);
        let mut queue = self.queue();
        let mine = |w: &Waiter| w.thread == thread && w.since == me.0.since;
        if let Some(i) = queue.waiting.iter().position(mine) {
            queue.waiting.remove(i);
        }
        drop(queue);
        self.waiters.fetch_sub(1, Ordering::SeqCst);
        let waited = u64::try_from(me.0.since.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.waited.fetch_add(waited, Ordering::Relaxed);
        ended
    }

    fn wait_as(&self, me: &Turn, wait: &mut Wait<'_>) -> Result<(), NoLock> {
        loop {
            // Also when it is free: its guest takes no such call any more.
            if wait.is_refused() {
                return Err(NoLock::Gone);
            }
            match self.retry(me) {
                Try::Taken => return Ok(()),
                // Outside the server's wait: only a release ends that one.
                Try::NotYet => std::thread::sleep(LOOK),
                Try::Held if wait.is_over(self) => {
                    return Err(if wait.is_refused() {
                        NoLock::Gone
                    } else {
                        NoLock::Late
                    });
                }
                Try::Held => match server_wait::wait(self, me, wait) {
                    Some(Ok(true)) => return Ok(()),
                    Some(Ok(false)) => {}
                    Some(Err(e)) => return Err(e),
                    // A server before `soulshale.hosting` 1.4 cannot wait for it.
                    None => self.sleep(wait),
                },
            }
        }
    }

    /// Sleeps until the domain is free or the wait is over.
    fn sleep(&self, wait: &Wait<'_>) {
        let mut queue = self.queue();
        while self.owner.load(Ordering::SeqCst) != 0 && !wait.is_over(self) {
            queue = self
                .free
                .wait(queue)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Lets the threads that wait look again whether they wait for too long.
    pub fn look(&self) {
        // Its lock: a waiter that saw it held sleeps by now.
        drop(self.queue());
        self.free.notify_all();
        server_wait::wake(self);
    }

    fn unlock(&self) {
        if self.depth.fetch_sub(1, Ordering::Relaxed) != 1 {
            return;
        }
        #[cfg(debug_assertions)]
        RANKS.with_borrow_mut(|r| {
            if let Some(i) = r.iter().rposition(|x| Some(*x) == self.rank) {
                r.remove(i);
            }
        });
        // Until its next holder says so, nobody knows when it took it: a wait is not over then.
        self.since.store(u64::MAX, Ordering::Relaxed);
        // Before it is free: a thread that finds it free must not find an old time.
        if self.waiters.load(Ordering::SeqCst) > 0 {
            self.queue().freed = Some(Instant::now());
        }
        self.owner.store(0, Ordering::SeqCst);
        if self.waiters.load(Ordering::SeqCst) > 0 {
            // Taking the queue's lock waits until a waiter that saw it held sleeps. All wake up:
            // whose turn it is they find out themselves.
            drop(self.queue());
            self.free.notify_all();
            server_wait::wake(self);
        }
    }
}

/// A waiting thread's place in the order.
#[derive(Debug)]
pub struct Turn(Waiter);

/// A held domain; released on drop.
#[derive(Debug)]
pub struct Guard(Arc<Domain>);

impl Guard {
    /// The domain it holds.
    pub fn domain(&self) -> &Domain {
        &self.0
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.unlock();
    }
}

/// The domains taken by an outermost guest call; released (and the thread's hold cleared) on
/// drop.
#[derive(Debug)]
pub struct Held {
    _first: Option<Guard>,
    _rest: Vec<Guard>,
}

impl Held {
    /// None, for a call outside the ticks.
    pub fn apart() -> Held {
        CURRENT.with(|c| c.set(Some(Hold::Apart)));
        Held {
            _first: None,
            _rest: Vec::new(),
        }
    }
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
            global: Arc::new(Domain::new(Some(u64::MAX - 1))),
            shared: Arc::new(Domain::new(Some(u64::MAX))),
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
            worlds.push(Arc::new(Domain::new(Some(rank))));
        }
        Arc::clone(&worlds[i])
    }

    /// Takes what an outermost call holds; a wait goes as `wait` says.
    pub fn enter(&self, hold: Hold, wait: &mut Wait<'_>) -> Result<Held, NoLock> {
        let held = match hold {
            Hold::Apart => return Ok(Held::apart()),
            Hold::Owner(key) => Held {
                _first: Some(self.owner(key).lock(wait)?),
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
                    _first: Some(global),
                    _rest: rest,
                }
            }
        };
        CURRENT.with(|c| c.set(Some(hold)));
        Ok(held)
    }

    /// Takes an owner's domain as an outermost call does, if nobody holds it or waits for it.
    pub fn try_enter(&self, key: OwnerKey) -> Option<Held> {
        let held = Held {
            _first: Some(self.owner(key).try_lock()?),
            _rest: Vec::new(),
        };
        CURRENT.with(|c| c.set(Some(Hold::Owner(key))));
        Some(held)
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
        let domain = Domain::of_guest();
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

    fn waiter(ticks: bool, since: Instant) -> Waiter {
        Waiter {
            thread: 0,
            ticks,
            since,
            let_by: 0,
        }
    }

    #[test]
    fn ticks_go_first_until_a_background_thread_is_overdue() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let background = waiter(false, start);
        let tick = waiter(true, at(100));
        assert!(tick.before(&background, at(100)));
        assert!(!background.before(&tick, at(100)));
        // The older tick, but not at once.
        let younger = waiter(true, at(110));
        assert!(tick.before(&younger, at(110)));
        assert!(!waiter(true, at(110)).before(&waiter(true, at(111)), at(110)));
        assert!(!younger.before(&tick, at(120)));
        // Overdue, the background thread goes before the ticks that came after.
        let late = waiter(true, at(600));
        assert!(background.before(&late, at(600)));
        assert!(!late.before(&background, at(600)));
        // Not before one that let another go by already.
        let waited = Waiter {
            let_by: LET_BY,
            ..late
        };
        assert!(waited.before(&background, at(600)));
        assert!(!background.before(&waited, at(600)));
    }

    #[test]
    fn a_waiter_whose_guest_takes_no_calls_leaves() {
        let domain = Domain::of_guest();
        let gone = Arc::new(AtomicU32::new(0));
        let held = domain.try_lock().expect("it is free");
        let waiting = {
            let (domain, gone) = (Arc::clone(&domain), Arc::clone(&gone));
            std::thread::spawn(move || {
                let refuses = || gone.load(Ordering::Relaxed) != 0;
                let mut wait = Wait::new(core::ptr::null_mut());
                wait.refuses = Some(&refuses);
                domain.lock(&mut wait).err()
            })
        };
        while domain.waiters.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        gone.store(1, Ordering::Relaxed);
        domain.look();
        // While the domain is held still.
        assert_eq!(waiting.join().expect("it ended"), Some(NoLock::Gone));
        drop(held);
        assert!(domain.try_lock().is_some(), "nobody waits");
    }

    #[test]
    fn a_tick_waits_for_the_running_turn_only() {
        const TURN: Duration = Duration::from_millis(4);
        let domain = Domain::of_guest();
        let (done, turns) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU64::new(0)));
        let background: Vec<_> = (0..3)
            .map(|_| {
                let (domain, done) = (Arc::clone(&domain), Arc::clone(&done));
                let turns = Arc::clone(&turns);
                std::thread::spawn(move || {
                    while done.load(Ordering::Relaxed) == 0 {
                        let mut wait = Wait::new(core::ptr::null_mut());
                        let _held = domain.lock(&mut wait).expect("no server refuses it");
                        turns.fetch_add(1, Ordering::Relaxed);
                        std::thread::sleep(TURN);
                    }
                })
            })
            .collect();
        // How many turns began while the tick waited; a busy machine may add one now and then.
        let mut before: Vec<u64> = (0..40)
            .map(|_| {
                std::thread::sleep(Duration::from_millis(1));
                let mut wait = Wait::new(core::ptr::null_mut());
                wait.in_tick();
                let came = turns.load(Ordering::Relaxed);
                let _held = domain.lock(&mut wait).expect("no server refuses it");
                turns.load(Ordering::Relaxed) - came
            })
            .collect();
        done.store(1, Ordering::Relaxed);
        for t in background {
            t.join().expect("a thread panicked");
        }
        before.sort_unstable();
        assert!(before[30] <= 1, "turns before the tick's: {before:?}");
    }

    /// More background threads than get their turn within [`OVERDUE`], so one is always overdue.
    #[test]
    fn a_tick_waits_for_few_turns_however_many_threads_are_overdue() {
        const TURN: Duration = Duration::from_millis(20);
        let domain = Domain::of_guest();
        let (done, turns) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU64::new(0)));
        let background: Vec<_> = (0..40)
            .map(|_| {
                let (domain, done) = (Arc::clone(&domain), Arc::clone(&done));
                let turns = Arc::clone(&turns);
                std::thread::spawn(move || {
                    while done.load(Ordering::Relaxed) == 0 {
                        let mut wait = Wait::new(core::ptr::null_mut());
                        let _held = domain.lock(&mut wait).expect("no server refuses it");
                        turns.fetch_add(1, Ordering::Relaxed);
                        std::thread::sleep(TURN);
                    }
                })
            })
            .collect();
        std::thread::sleep(OVERDUE + 5 * TURN);
        let mut before: Vec<u64> = (0..20)
            .map(|_| {
                let mut wait = Wait::new(core::ptr::null_mut());
                wait.in_tick();
                let came = turns.load(Ordering::Relaxed);
                let _held = domain.lock(&mut wait).expect("no server refuses it");
                turns.load(Ordering::Relaxed) - came
            })
            .collect();
        let all = turns.load(Ordering::Relaxed);
        done.store(1, Ordering::Relaxed);
        for t in background {
            t.join().expect("a thread panicked");
        }
        before.sort_unstable();
        // The one that was woken and one that was overdue; a busy machine may add one now and then.
        assert!(before[14] <= 2, "turns before the tick's: {before:?}");
        assert!(all >= 30, "the background threads go on: {all} turns");
    }

    #[test]
    fn ticks_do_not_starve_a_background_thread() {
        let domain = Domain::of_guest();
        let done = Arc::new(AtomicU32::new(0));
        let ticks: Vec<_> = (0..3)
            .map(|_| {
                let (domain, done) = (Arc::clone(&domain), Arc::clone(&done));
                std::thread::spawn(move || {
                    while done.load(Ordering::Relaxed) == 0 {
                        let mut wait = Wait::new(core::ptr::null_mut());
                        wait.in_tick();
                        let _held = domain.lock(&mut wait).expect("no server refuses it");
                        std::thread::sleep(Duration::from_millis(1));
                    }
                })
            })
            .collect();
        let start = Instant::now();
        for _ in 0..2 {
            let mut wait = Wait::new(core::ptr::null_mut());
            let _held = domain.lock(&mut wait).expect("no server refuses it");
        }
        let waited = start.elapsed();
        done.store(1, Ordering::Relaxed);
        for t in ticks {
            t.join().expect("a thread panicked");
        }
        assert!(waited < 6 * OVERDUE, "it waited {waited:?}");
    }

    #[test]
    fn a_waiter_that_does_not_take_its_turn_is_passed_over() {
        let domain = Domain::of_guest();
        let held = domain.try_lock().expect("it is free");
        // A tick that lends its world to somebody and does not look at the domain.
        domain.queue().waiting.push(waiter(true, Instant::now()));
        domain.waiters.fetch_add(1, Ordering::SeqCst);
        let background = {
            let domain = Arc::clone(&domain);
            std::thread::spawn(move || {
                let mut wait = Wait::new(core::ptr::null_mut());
                drop(domain.lock(&mut wait).expect("no server refuses it"));
            })
        };
        std::thread::sleep(Duration::from_millis(5));
        drop(held);
        background.join().expect("it got the domain");
        assert!(domain.try_lock().is_none(), "somebody waits: no shortcut");
    }
}
