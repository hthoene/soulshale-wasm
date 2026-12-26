//! The join gate of a guest (`soulshale.hosting` 1.8): while its background task keeps it busy, the
//! server holds back the player who joins instead of waiting itself with the whole world.
//!
//! Only for a guest that hears of joins at that moment, by `PLAYER_JOIN` or by `ENTITY_WORLD_CHANGE`,
//! which tells that the player arrives in the world: not with the event in its `late-events`, and not
//! with one instance per world, whose events run beside its tasks.
//!
//! The event comes a moment after the answer, so no task may begin in between: a task that starts
//! notes that it holds the guest and then looks for a question, and a question is noted before it
//! looks whether the guest is held. One of the two always sees the other.

use core::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use soulshale_abi::events::event;
use soulshale_abi::hosting::JoinGate;
use soulshale_abi::{Bool, status};

use crate::engine::{EPOCH_MS, epoch};
use crate::guest::Guest;

/// How long after a question no background task begins, in epochs. The server asks again in each
/// tick while a player waits.
const PAUSE: u64 = 250 / EPOCH_MS;
/// The longest a task is held back, however many players join.
const LONGEST: u64 = 10_000 / EPOCH_MS;
/// How often a task that is held back looks again.
const LOOK: Duration = Duration::from_millis(5);

/// The events of a joining player that a world waits for.
const JOIN_EVENTS: [u32; 2] = [event::PLAYER_JOIN, event::ENTITY_WORLD_CHANGE];

/// What a guest knows of the server's questions.
#[derive(Debug, Default)]
pub struct Joins {
    /// The server has its gate.
    set: AtomicBool,
    /// The epoch of the last question; 0: there was none.
    asked: AtomicU64,
}

/// A background task on its way into its guest.
pub struct Start(u64);

impl Guest {
    /// It listens to events of `kind` from now on.
    pub fn listens(self: &Arc<Self>, kind: u32) {
        if !JOIN_EVENTS.contains(&kind) || self.per_owner() || self.kept.contains(&kind) {
            return;
        }
        let Some(layer) = crate::layer() else { return };
        // On an older server the world waits for the guest.
        let Some(hosting) = layer.gates else { return };
        if self.joins.set.swap(true, Ordering::AcqRel) {
            return;
        }
        let user = Box::into_raw(Box::new(Arc::downgrade(self))).cast();
        let gate = JoinGate {
            size: soulshale_abi::size_of::<JoinGate>(),
            ready,
            drop: Some(drop_guest),
            user,
        };
        // SAFETY: the host's table; the record lives during the call.
        let s = unsafe { (hosting.set_join_gate)(layer.id, self.child(), &raw const gate) };
        if s != status::OK {
            self.joins.set.store(false, Ordering::Release);
            // SAFETY: made above; the server refused the gate and did not take it.
            unsafe { drop_guest(user) };
        }
    }

    /// Whether it can take a join now; its tasks that have not begun wait a moment from here on.
    fn takes_joins(&self) -> bool {
        self.joins.asked.store(epoch().max(1), Ordering::SeqCst);
        !self.runs() || !self.main.is_others()
    }

    /// Whether a background task has to let a join go first.
    pub fn holds_back(&self, start: &Start) -> bool {
        let asked = self.joins.asked.load(Ordering::SeqCst);
        let now = epoch();
        asked != 0 && now.saturating_sub(asked) < PAUSE && now.saturating_sub(start.0) < LONGEST
    }

    /// Waits while a join goes first, unless the guest is going to be removed.
    pub fn let_joins_in(&self, start: &Start) {
        while self.holds_back(start) && !self.is_ending() {
            std::thread::sleep(LOOK);
        }
    }
}

impl Start {
    pub fn now() -> Start {
        Start(epoch())
    }
}

unsafe extern "C" fn ready(user: *mut c_void) -> Bool {
    // SAFETY: the guest of `listens`, alive until `drop_guest`.
    let guest = unsafe { user.cast::<Weak<Guest>>().as_ref() }.and_then(Weak::upgrade);
    Bool::from(guest.is_none_or(|g| g.takes_joins()))
}

unsafe extern "C" fn drop_guest(user: *mut c_void) {
    // SAFETY: made by `listens`; dropped once.
    drop(unsafe { Box::from_raw(user.cast::<Weak<Guest>>()) });
}
