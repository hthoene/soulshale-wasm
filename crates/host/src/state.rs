//! The state of one guest instance (its wasmtime store's data).

use core::ffi::c_void;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::Duration;

use soulshale_abi::PluginId;
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxView, WasiView};

use crate::domain::OwnerKey;
use crate::guest::Guest;
use crate::handles::Handles;
use crate::quota::Hold;

/// A native pointer kept during one callback on one thread.
#[derive(Clone, Copy, Debug)]
pub struct Raw(pub *const c_void);

// SAFETY: a `Raw` lives in a frame of a callback and is used only on the thread that runs it.
unsafe impl Send for Raw {}

/// A running callback.
#[derive(Debug)]
pub struct Frame {
    /// Its native context (null for callbacks without one).
    pub ctx: Raw,
    /// Where its out records start in [`State::outs`] (slot 1 is the first).
    pub outs: usize,
    /// The record of the event it delivers (null for other callbacks) and the record's
    /// number in the event records (what `event-changes` may write back).
    pub event: (Raw, u32),
    /// The records it passes that got fields after their release, with their number in the
    /// generated `later-fields` ([`crate::rt::NO_RECORD`] for none).
    pub params: [(Raw, u32); 2],
    /// The packet a packet listener sees (null for other callbacks).
    pub packet: Raw,
}

/// The deadline of the running entry, in epochs.
#[derive(Clone, Copy, Debug, Default)]
pub struct Deadline {
    /// The epoch at which the deadline fires next.
    pub at: u64,
    /// Epochs from the soft deadline to the hard one.
    pub rest: u64,
    /// Whether the soft deadline was reached.
    pub soft: bool,
    /// The epoch at which the entry ends even when the server took the time (host calls do not
    /// count towards the deadlines above).
    pub end: u64,
    /// The thread's CPU time at the soft deadline (`None`: unknown).
    pub cpu: Option<Duration>,
    /// Milliseconds the guest waited by its own wish (a sleep) since the soft deadline.
    pub slept: u64,
    /// Epochs the hard deadline was moved for time the thread did not run.
    pub moved: u64,
}

/// The most epochs a hard deadline moves in all when the thread does not run.
const MAX_MOVED: u64 = 1000;

impl Deadline {
    /// The epochs left to the hard deadline.
    pub fn left(&self, now: u64) -> u64 {
        let rest = if self.soft { 0 } else { self.rest };
        let hard = self.at.saturating_add(rest).min(self.end);
        hard.saturating_sub(now)
    }

    /// The soft deadline was reached at `now`; the epochs to the hard one.
    pub fn warned(&mut self, cpu: Option<Duration>, now: u64) -> u64 {
        self.soft = true;
        self.cpu = cpu;
        self.slept = 0;
        self.at = (now + self.rest).min(self.end);
        self.at.saturating_sub(now).max(1)
    }

    /// The hard deadline was reached at `now`: the epochs the guest still gets when the thread
    /// did not run all the time since the soft one (a busy or paused machine), none when the
    /// guest used it up.
    pub fn stalled(&mut self, cpu: Option<Duration>, now: u64) -> Option<u64> {
        let ran = cpu?.saturating_sub(self.cpu?).as_millis();
        let used = u64::try_from(ran).ok()?.saturating_add(self.slept) / crate::engine::EPOCH_MS;
        let more = self
            .rest
            .saturating_sub(used)
            .min(MAX_MOVED.saturating_sub(self.moved))
            .min(self.end.saturating_sub(now));
        if more == 0 {
            return None;
        }
        self.moved += more;
        self.at = now + more;
        Some(more)
    }

    /// Gives the entry back the epochs `spent` in the server up to `now`; the epochs to its
    /// next deadline.
    pub fn give_back(&mut self, spent: u64, now: u64) -> u64 {
        self.at = self.at.saturating_add(spent);
        if now >= self.end {
            self.at = now;
            self.soft = true;
            return 0;
        }
        self.at.min(self.end).saturating_sub(now).max(1)
    }
}

/// What the instances of a per-owner guest replay: the template's registration results, and
/// this instance's callbacks by registration.
#[derive(Default)]
pub struct Replay {
    /// The template's results, by registration.
    pub results: std::sync::Arc<Vec<Box<dyn std::any::Any + Send + Sync>>>,
    /// This instance's function indices and user data, by registration.
    pub users: HashMap<u32, (Vec<u32>, u64)>,
}

/// The data of a guest instance's store.
pub struct State {
    /// The guest's id.
    pub id: String,
    /// The guest's plugin id (its child id).
    pub child: PluginId,
    /// The guest.
    pub guest: Weak<Guest>,
    /// Its way into the server log, shared with the guest's other instances.
    pub log: Arc<crate::logpipe::GuestLog>,
    /// The use of its folder, shared likewise.
    pub folder: Arc<crate::folder::Folder>,
    /// The folders of other plugins it may read.
    pub others: crate::others::Folders,
    /// The owner this instance serves.
    pub owner: OwnerKey,
    /// WASI.
    pub wasi: WasiCtx,
    /// WASI's resources.
    pub table: ResourceTable,
    /// The timers it made.
    pub timers: crate::wait::Timers,
    /// Memory and table limits.
    pub limits: Limiter,
    /// The running callbacks.
    pub frames: Vec<Frame>,
    /// The out records the running callbacks passed, each frame's after the one below
    /// (one list kept between calls: no allocation per callback).
    pub outs: Vec<(usize, Raw)>,
    /// The guest's handles.
    pub handles: Handles,
    /// The chunks it keeps loaded.
    pub chunks: HashSet<Hold>,
    /// The host's templates it placed that hold no command.
    pub plain_templates: HashSet<u64>,
    /// Byte sinks a guest passed in records, by slot (boxed: the sinks point to them while the
    /// map grows).
    #[allow(
        clippy::box_collection,
        reason = "the native sink keeps the vector's address"
    )]
    pub buffers: HashMap<u32, Box<Vec<u8>>>,
    /// The block packed events are packed into, kept between events.
    pub pack: Vec<u8>,
    /// The number of the next registration (per-owner guests).
    pub seq: u32,
    /// Whether this is a per-owner guest's template instance in `load` or `enable`.
    pub template: bool,
    /// A per-owner guest's replay (instances after the template, in `load` and `enable`).
    pub replay: Option<Replay>,
    /// This instance's registrations of the replay, kept after it.
    pub replayed: HashMap<u32, (Vec<u32>, u64)>,
    /// The running entry's deadline.
    pub deadline: Deadline,
    /// Host calls made.
    pub host_calls: u64,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// The memory limit of an instance, and its memory in use.
#[derive(Debug)]
pub struct Limiter {
    /// The most bytes, over all linear memories, GC heaps and tables of the component.
    pub max_memory: usize,
    /// The bytes in use.
    pub memory: usize,
}

/// The most core instances and the most tables of a component (a packed plugin has less than
/// ten).
const MAX_INSTANCES: usize = 100;
/// The most linear memories of a component: each reserves gigabytes of address space.
const MAX_MEMORIES: usize = 20;
/// The bytes of a table's element.
const ELEMENT: usize = size_of::<usize>();

impl Limiter {
    /// Counts something that grows from `current` to `desired` bytes; false when it may not.
    fn grow(&mut self, current: usize, desired: usize) -> bool {
        let total = self.memory.saturating_sub(current).saturating_add(desired);
        if total > self.max_memory {
            return false;
        }
        self.memory = total;
        true
    }
}

impl wasmtime::ResourceLimiter for Limiter {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(maximum.is_none_or(|m| desired <= m) && self.grow(current, desired))
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(maximum.is_none_or(|m| desired <= m)
            && self.grow(
                current.saturating_mul(ELEMENT),
                desired.saturating_mul(ELEMENT),
            ))
    }

    fn instances(&self) -> usize {
        MAX_INSTANCES
    }

    fn tables(&self) -> usize {
        MAX_INSTANCES
    }

    fn memories(&self) -> usize {
        MAX_MEMORIES
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_the_thread_did_not_run_does_not_count() {
        let ms = Duration::from_millis;
        let mut d = Deadline {
            at: 5,
            rest: 45,
            end: 10_000,
            ..Deadline::default()
        };
        assert_eq!(d.warned(Some(ms(100)), 5), 45);
        // It ran 5 of the 45 ms: it gets the other 40, and then only what is still left.
        assert_eq!(d.stalled(Some(ms(105)), 50), Some(40));
        assert_eq!(d.stalled(Some(ms(145)), 90), None);
        // A sleep counts as used, and so does everything when the time is unknown.
        d.warned(Some(ms(200)), 100);
        d.slept = 45;
        assert_eq!(d.stalled(Some(ms(200)), 145), None);
        d.warned(None, 200);
        assert_eq!(d.stalled(None, 245), None);
        // A machine that stands still for long ends it as well.
        d.warned(Some(ms(300)), 300);
        let mut now = 345;
        while let Some(more) = d.stalled(Some(ms(300)), now) {
            now += more;
        }
        assert_eq!(d.moved, MAX_MOVED);
        assert!(now <= 345 + MAX_MOVED);
    }

    #[test]
    fn the_server_s_time_ends_an_entry_too() {
        let mut d = Deadline {
            at: 5,
            rest: 45,
            soft: false,
            end: 1000,
            ..Deadline::default()
        };
        assert_eq!(d.left(0), 50);
        // The server's time moves the deadline: 2 of the 5 epochs of the guest passed.
        assert_eq!(d.give_back(100, 102), 3);
        assert_eq!(d.left(102), 48);
        // Up to the end of the entry.
        assert_eq!(d.give_back(890, 994), 1);
        assert_eq!(d.left(994), 6);
        assert_eq!(d.give_back(10, 1004), 0);
        assert!(d.soft, "the next check stops the guest");
        assert_eq!(d.left(1004), 0);
    }
}
