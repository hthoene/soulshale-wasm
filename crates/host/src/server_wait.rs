//! Waiting for a domain another thread holds, through the server (`soulshale.hosting` 1.4
//! `wait_lock`). The wait lends the world of the callback, and when the holder waits for this
//! thread, the holder runs the call that needs the domain. So a holder that waits for a world or
//! for another plugin's lock always goes on. A server before 1.4 cannot do that: there the thread
//! sleeps until the domain is free.

use core::ffi::c_void;
use std::panic::AssertUnwindSafe;

use soulshale_abi::hosting::{HostedLock, lock_wait};
use soulshale_abi::{Bool, Ctx, status};

use crate::domain::{Domain, Try, Turn};
use crate::patience::Limit;

/// How a thread waits for a domain.
pub struct Wait<'a> {
    /// The context of the callback that needs it; null for none.
    ctx: Ctx,
    /// Whether a tick waits with it, when the caller knows it already.
    ticks: bool,
    /// Makes the call that needs the domain, on the thread that holds it. False when it cannot
    /// run there; then it did nothing.
    call: Option<&'a mut dyn FnMut() -> bool>,
    /// How long it waits; none: until the domain is free.
    pub limit: Option<Limit>,
    /// Whether what it waits for takes no such call any more: then the wait ends at once. Who
    /// changes the answer calls [`Domain::look`].
    pub refuses: Option<&'a dyn Fn() -> bool>,
}

impl<'a> Wait<'a> {
    /// For something only this thread can do.
    pub fn new(ctx: Ctx) -> Wait<'a> {
        Wait {
            ctx,
            ticks: false,
            call: None,
            limit: None,
            refuses: None,
        }
    }

    /// For `call`, which the thread that holds the domain may run instead.
    pub fn for_call(ctx: Ctx, call: &'a mut dyn FnMut() -> bool) -> Wait<'a> {
        Wait {
            ctx,
            ticks: false,
            call: Some(call),
            limit: None,
            refuses: None,
        }
    }

    /// Notes that a tick waits with it.
    pub fn in_tick(&mut self) {
        self.ticks = true;
    }

    /// Whether one of the server's ticks waits with it.
    pub fn ticks(&self) -> bool {
        self.ticks || crate::layer().is_some_and(|l| l.owns(self.ctx))
    }

    /// Whether it waited for `domain` for long enough, or in vain.
    pub fn is_over(&self, domain: &Domain) -> bool {
        self.is_refused()
            || self
                .limit
                .as_ref()
                .is_some_and(|l| l.is_over(domain.since()))
    }

    /// Whether what it waits for takes no such call any more.
    pub fn is_refused(&self) -> bool {
        self.refuses.is_some_and(|refuses| refuses())
    }

    /// The context of the callback.
    pub fn ctx(&self) -> Ctx {
        self.ctx
    }
}

/// Why a thread did not get a domain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoLock {
    /// The thread that holds it made the call.
    Ran,
    /// Its holder waits for this thread and cannot make the call.
    Refused,
    /// The wait was over ([`Wait::limit`]).
    Late,
    /// What it waited for takes no such call any more ([`Wait::refuses`]).
    Gone,
}

/// The server's id of this thread; none on a server before 1.4.
pub fn token() -> Option<u64> {
    let layer = crate::layer()?;
    let mut token = 0;
    // SAFETY: the host's table; the place lives during the call.
    let code = unsafe { (layer.locks?.lock_token)(layer.id, &raw mut token) };
    (code == status::OK && token != 0).then_some(token)
}

/// What [`try_lock`] and [`call`] get.
struct User<'a, 'w> {
    domain: &'a Domain,
    turn: &'a Turn,
    /// A try took it.
    taken: bool,
    wait: &'a mut Wait<'w>,
}

unsafe extern "C" fn try_lock(user: *mut c_void) -> Bool {
    // SAFETY: the record of the running `wait`, which nobody else uses now.
    let user = unsafe { &mut *user.cast::<User<'_, '_>>() };
    let tried = user.domain.retry(user.turn);
    user.taken |= tried == Try::Taken;
    // Free but another thread's turn ends the wait too: nobody would wake this one. So does a
    // wait that took too long, which `Domain::wait_as` finds out itself.
    Bool::from(tried != Try::Held || user.wait.is_over(user.domain))
}

unsafe extern "C" fn call(user: *mut c_void) -> Bool {
    // SAFETY: the record of a `wait` whose thread is blocked until this returns.
    let user = unsafe { &mut *user.cast::<User<'_, '_>>() };
    let Some(call) = user.wait.call.as_mut() else {
        return 0;
    };
    // A call that panicked left no result, which its thread reports.
    Bool::from(std::panic::catch_unwind(AssertUnwindSafe(call)).unwrap_or(true))
}

/// Waits until `domain` is free and takes it for `turn`; false when it is another one's turn
/// ([`Try::NotYet`]), `None` when the server cannot wait for it.
pub fn wait(domain: &Domain, turn: &Turn, wait: &mut Wait<'_>) -> Option<Result<bool, NoLock>> {
    let layer = crate::layer()?;
    let locks = layer.locks?;
    let (ctx, nests) = (wait.ctx, wait.call.is_some());
    let mut user = User {
        domain,
        turn,
        taken: false,
        wait,
    };
    let lock = HostedLock {
        size: soulshale_abi::size_of::<HostedLock>(),
        ctx,
        holder: domain.owner().as_ptr().cast_const(),
        try_lock,
        call: nests.then_some(call),
        user: (&raw mut user).cast(),
    };
    let mut ended = lock_wait::REFUSED;
    // SAFETY: the host's table; the record and what it points to live during the call.
    let code = unsafe { (locks.wait_lock)(layer.id, &raw const lock, &raw mut ended) };
    if code != status::OK {
        return None;
    }
    Some(match ended {
        lock_wait::TAKEN => Ok(user.taken),
        lock_wait::RAN => Err(NoLock::Ran),
        _ => Err(NoLock::Refused),
    })
}

/// Wakes the threads in [`wait`] for `domain`, which is free now.
pub fn wake(domain: &Domain) {
    if let Some(layer) = crate::layer()
        && let Some(locks) = layer.locks
    {
        // SAFETY: the host's table; the pointer only names the lock.
        let _ = unsafe { (locks.wake_lock)(layer.id, domain.owner().as_ptr().cast()) };
    }
}
