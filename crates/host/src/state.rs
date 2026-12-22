//! The state of one guest instance (its wasmtime store's data).

use core::ffi::c_void;
use std::collections::{HashMap, HashSet};
use std::sync::Weak;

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
}

impl Deadline {
    /// The epochs left to the hard deadline.
    pub fn left(&self, now: u64) -> u64 {
        let rest = if self.soft { 0 } else { self.rest };
        let hard = self.at.saturating_add(rest).min(self.end);
        hard.saturating_sub(now)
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
    /// The owner this instance serves.
    pub owner: OwnerKey,
    /// WASI.
    pub wasi: WasiCtx,
    /// WASI's resources.
    pub table: ResourceTable,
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
    fn the_server_s_time_ends_an_entry_too() {
        let mut d = Deadline {
            at: 5,
            rest: 45,
            soft: false,
            end: 1000,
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
