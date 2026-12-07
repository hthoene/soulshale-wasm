//! The state of one guest instance (its wasmtime store's data).

use core::ffi::c_void;
use std::collections::HashMap;
use std::sync::Weak;

use soulshale_abi::v2::PluginId;
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxView, WasiView};

use crate::domain::OwnerKey;
use crate::guest::Guest;
use crate::handles::Handles;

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

/// The memory and table limits of an instance, and its memory in use.
#[derive(Debug)]
pub struct Limiter {
    /// The most bytes of linear memory, over all memories of the component.
    pub max_memory: usize,
    /// The bytes of linear memory in use.
    pub memory: usize,
}

/// The most elements of one table.
const MAX_TABLE: usize = 1 << 20;

impl wasmtime::ResourceLimiter for Limiter {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let total = self.memory.saturating_sub(current).saturating_add(desired);
        if total > self.max_memory {
            return Ok(false);
        }
        self.memory = total;
        Ok(true)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(desired <= MAX_TABLE)
    }
}
