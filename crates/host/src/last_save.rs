//! What guests do once the last save of a stop is over (`lifecycle.after-last-save`).
//!
//! By then the layer is disabled and the server has forgotten its children. So the layer asks the
//! server for one call of its own, keeps the instances of the guests that asked over their
//! `disable`, and passes the call on. Like the server it does so only for a guest whose `disable`
//! ran to its end. A guest that is removed while the server runs is forgotten.
//!
//! The server gives all plugins together 10 seconds. On the thread of its call it answers only the log
//! and, since `soulshale.lifecycle` 1.5, the reads of the players' saved records, and only the layer:
//! the guests call under its id there, with the capabilities they have. So the guests run there one after another, each with its share of what is left of
//! [`TOGETHER`]: one that hangs takes no other's time.

use core::ffi::c_void;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use soulshale_abi::lifecycle::{LastSave, LastSaveSpec};
use soulshale_abi::{Status, status};

use crate::domain::OwnerKey;
use crate::enter;
use crate::guest::{Guest, Pays, Phase};
use crate::native;
use crate::quota;
use crate::rt::{Cx, Fail};

/// How many calls one guest may ask for, as a native plugin.
const MAX_CALLS: usize = 16;
/// How long all guests together may take, less than the server waits for the layer.
const TOGETHER: Duration = Duration::from_secs(9);

/// A call a guest asked for.
struct Call {
    guest: Arc<Guest>,
    /// The instance that asked.
    key: OwnerKey,
    /// The guest's function and its data, which goes with the memory of the instance.
    done: u32,
    user: u64,
}

#[derive(Default)]
struct Calls {
    asked: Vec<Call>,
    /// The server has the layer's own call.
    registered: bool,
}

/// The calls of all guests, in the order they asked.
#[derive(Default)]
pub struct LastSaves(Mutex<Calls>);

impl LastSaves {
    fn lock(&self) -> std::sync::MutexGuard<'_, Calls> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the guest asked for a call.
    pub fn has(&self, guest: &Arc<Guest>) -> bool {
        let calls = self.lock();
        calls.asked.iter().any(|c| Arc::ptr_eq(&c.guest, guest))
    }

    /// Forgets the calls of a guest that is removed.
    pub fn forget(&self, guest: &Arc<Guest>) {
        self.lock().asked.retain(|c| !Arc::ptr_eq(&c.guest, guest));
    }
}

/// `after-last-save` of a guest.
///
/// # Errors
/// `LIMIT` beyond [`MAX_CALLS`], and why the server refused the layer's own call.
pub fn ask(cx: &mut Cx<'_>, done: u32, user: u64) -> Result<(), Fail> {
    if done == 0 {
        return Err(Fail::invalid("the call has no function"));
    }
    // The instances of worlds repeat what the plugin asked for in `load` and `enable`.
    if cx.state.replay.is_some() {
        return Ok(());
    }
    let gone = || Fail::new(status::DISABLED, "the plugin is being removed");
    let guest = cx.state.guest.upgrade().ok_or_else(gone)?;
    let layer = crate::layer().ok_or_else(gone)?;
    let table = layer.tables.lifecycle.ok_or_else(gone)?;
    let mut calls = layer.last_saves.lock();
    let own = calls.asked.iter().filter(|c| Arc::ptr_eq(&c.guest, &guest));
    if own.count() >= MAX_CALLS {
        return Err(quota::limit(format!(
            "a plugin has at most {MAX_CALLS} calls after the last save"
        )));
    }
    if !calls.registered {
        let spec = LastSaveSpec {
            size: soulshale_abi::size_of::<LastSaveSpec>(),
            done: saved,
            drop: Some(dropped),
            user: core::ptr::null_mut(),
        };
        // SAFETY: the host's table; the record lives during the call. A call the server refuses it
        // does not drop, so `dropped` never waits for the lock held here.
        cx.status(unsafe { (table.after_last_save)(layer.id, &raw const spec) })?;
        calls.registered = true;
    }
    calls.asked.push(Call {
        key: cx.state.owner,
        guest,
        done,
        user,
    });
    Ok(())
}

/// The layer's own call: the last save is over.
unsafe extern "C" fn saved(_user: *mut c_void, save: *const LastSave) -> Status {
    crate::guard("the call after the last save", || {
        let Some(layer) = crate::layer() else {
            return status::OK;
        };
        let calls = std::mem::take(&mut layer.last_saves.lock().asked);
        if calls.is_empty() {
            return status::OK;
        }
        // The deadlines need the engine's clock, which stopped with the last guest.
        if let Err(e) = crate::engine::guest_added() {
            native::error(&format!("no plugin hears of the last save: {e}"));
            return status::ERROR;
        }
        let until = Instant::now() + TOGETHER;
        let count = calls.len();
        for (i, call) in calls.into_iter().enumerate() {
            let left = until.saturating_duration_since(Instant::now());
            let share = left / u32::try_from(count - i).unwrap_or(u32::MAX);
            if let Err(f) = call.guest.after_last_save(&call, save, share) {
                native::error(&format!(
                    "{} failed in its call after the last save: {}",
                    call.guest.id, f.message
                ));
            }
        }
        crate::engine::guest_removed();
        status::OK
    })
}

/// The server is done with the layer's call, or the layer is turned off before.
unsafe extern "C" fn dropped(_user: *mut c_void) {
    let _ = crate::guard("dropping the call after the last save", || {
        if let Some(layer) = crate::layer() {
            let mut calls = layer.last_saves.lock();
            calls.registered = false;
            let asked = std::mem::take(&mut calls.asked);
            drop(calls);
            // The last ones to hold their guests: without the lock.
            drop(asked);
        }
        status::OK
    });
}

impl Guest {
    /// Runs a call in the instance that asked for it, which was kept over `disable`
    /// ([`Guest::rest`]), for at most `time`.
    fn after_last_save(
        &self,
        call: &Call,
        save: *const LastSave,
        time: Duration,
    ) -> Result<(), Fail> {
        let busy = || Fail::new(status::WRONG_PHASE, "the plugin still runs");
        let layer = crate::layer().ok_or_else(busy)?;
        let slot = self
            .slot(call.key)
            .ok_or_else(|| Fail::new(status::DISABLED, "the plugin has no instance"))?;
        let _held = enter::idle_domains(layer, self, call.key).ok_or_else(busy)?;
        let mut store = slot.store.try_lock().map_err(|_| busy())?;
        // The server has forgotten the guest's own id.
        store.data_mut().child = layer.id;
        let phase = Phase::LastSave(u64::try_from(time.as_millis()).unwrap_or(u64::MAX));
        let ctx = core::ptr::null_mut();
        self.run(&mut store, &slot, ctx, (phase, Pays::Itself), |e| {
            crate::glue::call::last_save_fn(e, call.done, call.user, save)
        })
    }
}
