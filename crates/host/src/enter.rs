//! Entering a guest from a callback of the host: the domains the call needs, and the call on the
//! thread that holds one of them when that thread waits for this one.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use soulshale_abi::{Ctx, status};

use crate::Layer;
use crate::domain::{self, Domain, Guard, Held, Hold, OwnerKey};
use crate::guest::{Entry, Guest, LONG_WAIT, Status};
use crate::rt::{Callback, Fail};
use crate::server_wait::{NoLock, Wait};

impl Guest {
    /// Runs a callback of a registration: in the instance it belongs to, on the domains of
    /// its owner, with its deadline.
    pub fn enter<R>(
        self: &Arc<Self>,
        cb: &Callback,
        field: usize,
        ctx: Ctx,
        f: impl FnOnce(&mut Entry<'_>, u32, u64) -> Result<R, Fail>,
    ) -> Result<R, Fail> {
        if !matches!(self.status(), Status::Loading | Status::Enabled) {
            // The server still calls a crashed guest whose events stay cancelled.
            let code = if self.guards() {
                status::OK
            } else {
                status::DISABLED
            };
            return Err(Fail::new(code, "the plugin is disabled"));
        }
        let layer = crate::layer().ok_or_else(|| Fail::new(status::DISABLED, "no layer"))?;
        let mut call = Call {
            layer,
            guest: self,
            cb,
            field,
            ctx,
            hold: layer.hold_now(ctx),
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
    cb: &'a Callback,
    field: usize,
    ctx: Ctx,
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
        let mut there = || self.run_there();
        let held = domains(layer, guest, hold, &mut Wait::for_call(ctx, &mut there));
        match held {
            Ok(_held) => {
                if let Some(f) = self.f.take() {
                    let r = guest.call(layer, self.cb, self.field, (ctx, hold), f);
                    self.result = Some(r);
                }
            }
            Err(NoLock::Ran) => {}
            Err(NoLock::Refused) => self.result = Some(Err(refused(guest))),
        }
    }

    /// Makes the call on the thread that holds the domain it waits for, for its own thread,
    /// which is blocked meanwhile. False when the instance it needs runs there already.
    fn run_there(&mut self) -> bool {
        let guest = self.guest;
        // An instance runs only on the thread that holds its domain.
        let here = guest.per_owner() || self.layer.domains.shared.is_mine();
        if here && guest.is_running(guest.key(self.hold)) {
            return false;
        }
        domain::on_behalf(self.hold, || self.run());
        true
    }
}

/// The failure of a call whose guest cannot run while the server waits for the call.
pub fn refused(guest: &Guest) -> Fail {
    guest.stats.refused.fetch_add(1, Ordering::Relaxed);
    Fail {
        refused: true,
        ..Fail::new(
            status::ERROR,
            "the plugin is running, and what it waits for waits for this call",
        )
    }
}

/// The domains of an entry, released on drop.
pub struct Domains {
    _shared: Option<Shared>,
    _owner: Option<Held>,
}

/// The shared domain, held by one guest.
struct Shared {
    domain: Arc<Domain>,
    /// The guest that holds it around this one (its child id).
    outer: u32,
    _guard: Guard,
}

impl Drop for Shared {
    fn drop(&mut self) {
        self.domain.holder.store(self.outer, Ordering::Relaxed);
    }
}

impl Shared {
    /// Takes the shared domain for `guest`. The guest a tick (`ticks`) waits for longer than
    /// [`LONG_WAIT`] has kept it waiting.
    fn take(
        layer: &Layer,
        guest: &Guest,
        ticks: bool,
        wait: &mut Wait<'_>,
    ) -> Result<Shared, NoLock> {
        let domain = Arc::clone(&layer.domains.shared);
        let before = crate::engine::epoch();
        let holder = domain.holder.load(Ordering::Relaxed);
        let guard = domain.lock(wait);
        let now = crate::engine::epoch();
        let waited = now.saturating_sub(before);
        if ticks && waited * crate::engine::EPOCH_MS >= LONG_WAIT && holder != 0 {
            layer.kept_waiting(holder, waited, now);
        }
        let guard = guard?;
        let outer = domain.holder.swap(guest.child(), Ordering::Relaxed);
        Ok(Shared {
            domain,
            outer,
            _guard: guard,
        })
    }
}

/// Takes the domains of an entry that holds `hold`: the owner's on the outermost entry of the
/// thread, then the shared one for shared guests.
pub fn domains(
    layer: &Layer,
    guest: &Guest,
    hold: Hold,
    wait: &mut Wait<'_>,
) -> Result<Domains, NoLock> {
    let owner = match domain::current() {
        Some(_) => None,
        None => Some(layer.domains.enter(hold, wait)?),
    };
    let shared = if guest.per_owner() {
        None
    } else {
        let ticks = matches!(hold, Hold::Owner(OwnerKey::World(_))) || layer.owns(wait.ctx());
        Some(Shared::take(layer, guest, ticks, wait)?)
    };
    Ok(Domains {
        _shared: shared,
        _owner: owner,
    })
}
