//! Entering a guest from a callback of the host: the domains the call needs, and the call on the
//! thread that holds one of them when that thread waits for this one.
//!
//! A tick that waits for a guest which is busy outside the ticks does so before it takes the
//! shared domain, so the other worlds' ticks go on into the other guests.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use soulshale_abi::interop::interop_status;
use soulshale_abi::{Ctx, PluginId, status};

use crate::Layer;
use crate::domain::{self, Domain, Guard, Held, Hold, OwnerKey};
use crate::guest::{Entry, Guest, LONG_WAIT, Pays};
use crate::patience::{self, Late};
use crate::rt::{Callback, Fail};
use crate::server_wait::{NoLock, Wait};

/// Whether a callback comes after what waits for the guest ([`crate::backlog`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// It does, unless another guest call is around it: tasks and commands.
    Keeps,
    /// It does in one of the server's ticks: events, which also come on other threads.
    InTicks,
    /// It runs when it comes: callbacks on threads of their own (logins, the voice, generators) and
    /// those that answer the server or another plugin.
    Any,
}

impl Guest {
    /// Runs a callback of a registration: in the instance it belongs to, on the domains of
    /// its owner, with its deadline.
    pub fn enter<R>(
        self: &Arc<Self>,
        cb: &Callback,
        field: usize,
        (ctx, late, order): (Ctx, Late, Order),
        f: impl FnOnce(&mut Entry<'_>, u32, u64) -> Result<R, Fail>,
    ) -> Result<R, Fail> {
        self.enter_for(Pays::Itself, cb, field, (ctx, late, order), f)
    }

    /// [`Guest::enter`] with the time counted for the guest that `pays`.
    pub fn enter_for<R>(
        self: &Arc<Self>,
        pays: Pays<'_>,
        cb: &Callback,
        field: usize,
        (ctx, late, order): (Ctx, Late, Order),
        f: impl FnOnce(&mut Entry<'_>, u32, u64) -> Result<R, Fail>,
    ) -> Result<R, Fail> {
        if !self.runs() {
            return Err(self.disabled());
        }
        let layer = crate::layer().ok_or_else(|| Fail::new(status::DISABLED, "no layer"))?;
        let hold = match layer.hold_now(ctx) {
            // Its thread has no owner, whatever the context says: the ticks go on while it waits.
            Hold::Owner(OwnerKey::Global)
                if layer.locks.is_some() && domain::current().is_none() && late.beside_ticks() =>
            {
                Hold::Apart
            }
            hold => hold,
        };
        let mut call = Call {
            layer,
            guest: self,
            pays,
            cb,
            field,
            ctx,
            late,
            // Only the outermost call: one inside another call of a guest is part of that.
            delivers: domain::current().is_none()
                && match order {
                    Order::Keeps => true,
                    Order::InTicks => hold != Hold::Apart,
                    Order::Any => false,
                },
            outside: hold == Hold::Apart && late == Late::Function,
            hold,
            f: Some(f),
            result: None,
        };
        call.run();
        call.result.unwrap_or_else(|| {
            Err(Fail::new(
                status::PANICKED,
                "the layer panicked in a callback",
            ))
        })
    }
}

/// A callback on its way into a guest.
struct Call<'a, F, R> {
    layer: &'static Layer,
    guest: &'a Arc<Guest>,
    pays: Pays<'a>,
    cb: &'a Callback,
    field: usize,
    ctx: Ctx,
    late: Late,
    /// Whether it is a function called outside the ticks: a guest that is going to be removed
    /// takes none.
    outside: bool,
    /// Whether what waits for the guest is delivered first.
    delivers: bool,
    hold: Hold,
    /// The call; taken by the thread that makes it.
    f: Option<F>,
    result: Option<Result<R, Fail>>,
}

impl<F, R> Call<'_, F, R>
where
    F: FnOnce(&mut Entry<'_>, u32, u64) -> Result<R, Fail>,
{
    /// Makes the call, on this thread or on the one that holds a domain it needs.
    fn run(&mut self) {
        let (layer, guest, ctx, hold) = (self.layer, self.guest, self.ctx, self.hold);
        let (payer, late) = (self.pays.child(guest), self.late);
        // A call from within one of the guest's own learns that it is busy.
        let outside = self.outside && !guest.main.is_mine();
        let refuses = || outside && !guest.takes_calls();
        if refuses() {
            self.result = Some(Err(guest.disabled()));
            return;
        }
        let mut there = || self.run_there();
        let mut wait = Wait::for_call(ctx, &mut there);
        wait.refuses = Some(&refuses);
        let held = domains(layer, guest, (hold, payer, late), &mut wait);
        match held {
            // It changed while this thread took the domain.
            Ok(_) if refuses() => self.result = Some(Err(guest.disabled())),
            Ok(held) => {
                if self.delivers && guest.key(hold) == OwnerKey::Global {
                    guest.deliver(layer, (ctx, hold), None);
                }
                if let Some(f) = self.f.take() {
                    let r = guest.call(layer, self.cb, self.field, (ctx, hold, self.pays), f);
                    self.result = Some(r);
                }
                drop(held);
                // Freed by another thread after this one looked, and before the guest was idle.
                guest.free_if_idle(guest.key(hold));
            }
            Err(NoLock::Ran) => {}
            Err(NoLock::Gone) => self.result = Some(Err(guest.disabled())),
            Err(why) => self.result = Some(Err(refused(guest, why))),
        }
    }

    /// Makes the call on the thread that holds the domain it waits for, for its own thread,
    /// which is blocked meanwhile. False when the instance it needs runs there already.
    fn run_there(&mut self) -> bool {
        let guest = self.guest;
        let key = guest.key(self.hold);
        // An instance runs only on the thread that holds its domain.
        let here = match key {
            OwnerKey::Global => guest.main.is_mine(),
            OwnerKey::World(_) => self.layer.domains.owner(key).is_mine(),
        };
        if here && guest.is_running(key) {
            return false;
        }
        // Inside the call that thread is in.
        self.delivers = false;
        domain::on_behalf(self.hold, || self.run());
        true
    }
}

/// The failure of a call whose guest cannot run while the server waits for the call, or which must
/// not wait for it (`NO_WAIT` of `soulshale.interop`), or which waited for too long
/// ([`NoLock::Late`]). `BUSY`: the guest did nothing.
pub fn refused(guest: &Guest, why: NoLock) -> Fail {
    guest.stats.refused.fetch_add(1, Ordering::Relaxed);
    let late = why == NoLock::Late;
    Fail {
        refused: true,
        late,
        ..Fail::new(
            interop_status::BUSY,
            if late {
                "the plugin is busy with a background task"
            } else {
                "the plugin is running, and what it waits for waits for this call"
            },
        )
    }
}

/// The domains of an entry, released on drop.
pub struct Domains {
    _main: Option<Named>,
    _shared: Option<Named>,
    _owner: Option<Held>,
}

/// The shared domain or a guest's own, held for one guest.
struct Named {
    /// The guest it is held for around this call (its child id).
    outer: u32,
    guard: Guard,
}

impl Drop for Named {
    fn drop(&mut self) {
        let holder = &self.guard.domain().holder;
        holder.store(self.outer, Ordering::Relaxed);
    }
}

impl Named {
    /// Takes `domain` for a call `payer` (a child id) answers for. The guest a tick (`ticks`)
    /// waits for longer than [`LONG_WAIT`] has kept it waiting.
    fn take(
        layer: &Layer,
        domain: &Arc<Domain>,
        (payer, ticks): (PluginId, bool),
        wait: &mut Wait<'_>,
    ) -> Result<Named, NoLock> {
        let before = crate::engine::epoch();
        let holder = domain.holder.load(Ordering::Relaxed);
        let guard = domain.lock(wait);
        let now = crate::engine::epoch();
        let waited = now.saturating_sub(before);
        if ticks && waited * crate::engine::EPOCH_MS >= LONG_WAIT && holder != 0 {
            layer.kept_waiting(holder, waited, now);
        }
        Ok(Named::held(guard?, payer))
    }

    fn held(guard: Guard, payer: PluginId) -> Named {
        let outer = guard.domain().holder.swap(payer, Ordering::Relaxed);
        Named { outer, guard }
    }
}

/// The domains of an entry into the instance of `key`, if they are free now: this never waits.
pub fn idle_domains(layer: &Layer, guest: &Guest, key: OwnerKey) -> Option<Domains> {
    let main = key == OwnerKey::Global;
    let owner = match domain::current() {
        // The domain of another owner does not come after the ones this thread holds.
        Some(hold) if guest.per_owner() && guest.key(hold) != key => return None,
        Some(_) => None,
        None if main => Some(Held::apart()),
        None => Some(layer.domains.try_enter(key)?),
    };
    let main = if main {
        let guard = guest.main.try_lock()?;
        Some(Named::held(guard, guest.child()))
    } else {
        None
    };
    Some(Domains {
        _main: main,
        _shared: None,
        _owner: owner,
    })
}

/// How often a tick lets go of the shared domain because a background thread was faster.
const TRIES: u32 = 8;

/// Takes the domains of an entry that holds `hold`: the owner's on the outermost entry of the
/// thread, the shared one for shared guests in a tick, and the guest's own for its main instance,
/// held for the guest with the child id `payer`. `late` says whether a wait for the guest ends.
pub fn domains(
    layer: &Layer,
    guest: &Guest,
    (hold, payer, late): (Hold, PluginId, Late),
    wait: &mut Wait<'_>,
) -> Result<Domains, NoLock> {
    if matches!(hold, Hold::Owner(OwnerKey::World(_))) {
        wait.in_tick();
    }
    let outermost = domain::current().is_none();
    let owner = if outermost {
        Some(layer.domains.enter(hold, wait)?)
    } else {
        None
    };
    if guest.key(hold) != OwnerKey::Global {
        // A world's instance runs under the world's domain alone.
        return Ok(Domains {
            _main: None,
            _shared: None,
            _owner: owner,
        });
    }
    let ticks = wait.ticks() && hold != Hold::Apart;
    let shares = !guest.per_owner() && hold != Hold::Apart;
    let mut tries = 0;
    let (shared, main) = loop {
        let shared = if shares {
            let who = (payer, ticks);
            Some(Named::take(layer, &layer.domains.shared, who, wait)?)
        } else {
            None
        };
        if let Some(guard) = guest.main.try_lock() {
            break (shared, Named::held(guard, payer));
        }
        tries += 1;
        if shared.is_none() || !outermost || tries == TRIES {
            break (shared, own(layer, guest, (payer, late, ticks), wait)?);
        }
        // Not with the shared domain: the other guests go on.
        drop(shared);
        let main = own(layer, guest, (payer, late, ticks), wait)?;
        // At once, without a wait against the lock order: else the background threads that wait
        // for the guest go before this tick again.
        if let Some(guard) = layer.domains.shared.try_lock() {
            break (Some(Named::held(guard, payer)), main);
        }
        drop(main);
    };
    Ok(Domains {
        _main: Some(main),
        _shared: shared,
        _owner: owner,
    })
}

/// Waits for the domain of the guest's main instance. A tick waits only so long when the call may
/// fail then; so do a call without a context, which may be a tick's, and an event beside the ticks.
/// Only a tick (`ticks`) counts as kept waiting.
fn own(
    layer: &Layer,
    guest: &Guest,
    (payer, late, ticks): (PluginId, Late, bool),
    wait: &mut Wait<'_>,
) -> Result<Named, NoLock> {
    let who = (payer, ticks);
    if !(wait.ticks() || wait.ctx().is_null()) || !late.may_fail(guest) {
        return Named::take(layer, &guest.main, who, wait);
    }
    patience::limited(&guest.main, &guest.patience, |limit| {
        wait.limit = Some(limit);
        let taken = Named::take(layer, &guest.main, who, wait);
        wait.limit = None;
        taken
    })
}
