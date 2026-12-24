//! What the server keeps for a guest: its item stacks, containers, templates and chunks, its
//! callbacks. The guest's own memory limit does not see them, so the layer counts them: the
//! bytes up to a second limit of the same size, the rest by number.

use core::ffi::c_void;
use std::collections::HashMap;

use soulshale_abi::structures::TemplateInfo;
use soulshale_abi::worlds::{WorldInfo, world_flag};
use soulshale_abi::{ByteSink, Bytes, ListSink, WorldHandle, status};

use crate::rt::{Cx, Fail};

/// The most handles an instance holds at once.
const MAX_HANDLES: usize = 16_384;
/// The most chunks an instance keeps loaded.
const MAX_CHUNKS: usize = 4096;
/// The most callbacks a guest has registered at once (handlers, tasks, commands ...).
pub const MAX_CALLBACKS: usize = 10_000;
/// The most callbacks the server keeps until the guest stops (chat renderers).
pub const MAX_KEPT: usize = 1024;

/// The most forms whose answers a guest still gets.
pub const MAX_FORMS: usize = 4096;

/// The kinds of handles, as `HANDLE_KINDS` lists them.
const STACK: usize = 0;
const CONTAINER: usize = 1;
const CAPTURE: usize = 2;
const TEMPLATE: usize = 3;
const PLACEMENT: usize = 4;
// A new kind needs its bytes in `host_bytes`.
const _: () = assert!(crate::glue::HANDLE_KINDS.len() == 5);

/// A chunk a guest keeps loaded: the world (its handle's index and generation, which
/// never name another world) and the chunk's place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hold {
    /// By `set-force-loaded`.
    Forced((u32, u32), i32, i32),
    /// By `set-ticket`.
    Ticket((u32, u32), i32, i32),
}

impl Hold {
    fn world(self) -> (u32, u32) {
        match self {
            Hold::Forced(world, ..) | Hold::Ticket(world, ..) => world,
        }
    }
}

/// `LIMIT` with the reason.
pub fn limit(why: String) -> Fail {
    Fail::new(status::LIMIT, why)
}

unsafe extern "C" fn count(state: *mut c_void, data: Bytes) {
    // SAFETY: `state` is the counter of `stack_bytes`, alive during the call.
    if let Some(n) = unsafe { state.cast::<usize>().as_mut() } {
        *n = n.saturating_add(data.len);
    }
}

impl Cx<'_> {
    /// Checks that the server may keep more for the guest.
    pub fn room(&self) -> Result<(), Fail> {
        let max = self.state.limits.max_memory;
        if self.state.handles.bytes() >= max {
            return Err(limit(format!(
                "the server keeps {} MiB of item stacks, containers, templates and chunk \
                 captures for this plugin, its limit; release what it no longer needs",
                max >> 20
            )));
        }
        if self.state.handles.len() >= MAX_HANDLES {
            return Err(limit(format!(
                "this plugin holds {MAX_HANDLES} handles, its limit; release what it no longer \
                 needs"
            )));
        }
        Ok(())
    }

    /// The bytes the server keeps for a handle, estimated.
    pub(crate) fn host_bytes(&self, kind: usize, host: u64) -> usize {
        match kind {
            STACK => 128 + self.stack_bytes(host),
            CONTAINER => 4 << 10,
            CAPTURE => 64 << 10,
            // What it places, by `weigh_placement`.
            PLACEMENT => 0,
            _ => self.template_bytes(host),
        }
    }

    /// The bytes of a stack's components.
    fn stack_bytes(&self, host: u64) -> usize {
        let mut bytes = 0usize;
        let sink = ByteSink {
            size: soulshale_abi::size_of::<ByteSink>(),
            state: (&raw mut bytes).cast(),
            write: count,
        };
        if let Some(items) = crate::layer().and_then(|l| l.tables.items) {
            // SAFETY: the host's table; the sink and its counter live during the call.
            let _ = unsafe { (items.components)(self.plugin(), host, &raw const sink) };
        }
        bytes
    }

    /// The stack of a network form as NBT.
    pub(crate) fn wire_nbt(&self, wire: &[u8]) -> Option<Vec<u8>> {
        let items = crate::layer()?.tables.items?;
        let mut stack = 0u64;
        // SAFETY: the host's table; the bytes and the result live during the call.
        let made =
            unsafe { (items.from_wire)(self.plugin(), Bytes::new(wire), (&raw mut stack).cast()) };
        if made != status::OK || stack == 0 {
            return None;
        }
        let nbt = crate::native::read_bytes(|sink| {
            // SAFETY: the host's table and the stack made above.
            unsafe { (items.to_nbt)(self.plugin(), stack, sink) }
        });
        // SAFETY: as above; nothing else has the handle.
        let _ = unsafe { (items.release)(self.plugin(), stack) };
        nbt.ok()
    }

    /// The host's handle of a guest's structure template.
    pub(crate) fn template(&self, id: u64) -> Option<u64> {
        self.state.handles.get(TEMPLATE, id)
    }

    /// The structure file of a host's template.
    pub(crate) fn template_file(&self, host: u64) -> Option<Vec<u8>> {
        let structures = crate::layer()?.tables.structures?;
        crate::native::read_bytes(|sink| {
            // SAFETY: the host's table; the sink lives during the call.
            unsafe { (structures.save)(self.plugin(), host, sink) }
        })
        .ok()
    }

    fn template_bytes(&self, host: u64) -> usize {
        let mut info = core::mem::MaybeUninit::<TemplateInfo>::zeroed();
        let read = crate::layer()
            .and_then(|l| l.tables.structures)
            // SAFETY: the host's table; it writes the record on OK.
            .map(|t| unsafe { (t.info)(self.plugin(), host, info.as_mut_ptr()) });
        if read != Some(status::OK) {
            return 0;
        }
        // SAFETY: written by the host.
        let info = unsafe { info.assume_init() };
        let blocks = (info.blocks as usize).saturating_mul(info.palettes.max(1) as usize);
        blocks
            .saturating_mul(16)
            .saturating_add((info.entities as usize).saturating_mul(1 << 10))
    }

    /// Counts a stack again after a change.
    pub fn weigh(&mut self, id: u64) {
        if let Some(host) = self.state.handles.owned(STACK, id) {
            let bytes = self.host_bytes(STACK, host);
            self.state.handles.weigh(id, bytes);
        }
    }

    /// Counts a placement like its template, which it keeps when the guest releases that.
    pub fn weigh_placement(&mut self, placement: u64, template: u64) {
        let bytes = self
            .template(template)
            .map_or(0, |t| self.template_bytes(t));
        self.state.handles.weigh(placement, bytes);
    }

    /// Counts the stack put into a slot of a container of the guest.
    pub fn weigh_slot(&mut self, container: u64, slot: u32, stack: u64) {
        let bytes = self
            .state
            .handles
            .get(STACK, stack)
            .map_or(0, |host| self.stack_bytes(host));
        self.state.handles.weigh_slot(container, slot, bytes);
    }

    /// Whether a world is loaded.
    fn loaded(&self, (index, generation): (u32, u32)) -> bool {
        unsafe extern "C" fn flags(state: *mut c_void, info: *const WorldInfo) {
            // SAFETY: `state` is the number below; the host's record is valid during the push.
            if let (Some(out), Some(info)) =
                unsafe { (state.cast::<u32>().as_mut(), info.as_ref()) }
            {
                *out = info.flags;
            }
        }
        let Some(worlds) = crate::layer().and_then(|l| l.tables.worlds) else {
            return true;
        };
        let world = WorldHandle { index, generation };
        let mut found = 0u32;
        let sink = ListSink {
            size: soulshale_abi::size_of::<ListSink<WorldInfo>>(),
            state: (&raw mut found).cast(),
            push: flags,
        };
        // SAFETY: the host's table; the sink and its number live during the call.
        let s = unsafe { (worlds.info)(self.plugin(), world, &raw const sink) };
        match s {
            status::OK => found & world_flag::LOADED != 0,
            // The handle of a world that is gone.
            status::NOT_FOUND => false,
            _ => true,
        }
    }

    /// Notes a chunk the guest keeps loaded, or no longer. The server let the chunks of an
    /// unloaded world go, so at the limit those no longer count.
    pub fn hold_chunk(&mut self, hold: Hold, held: bool) -> Result<(), Fail> {
        if held && self.state.chunks.len() >= MAX_CHUNKS && !self.state.chunks.contains(&hold) {
            let mut worlds: HashMap<(u32, u32), bool> = HashMap::new();
            for hold in &self.state.chunks {
                let world = hold.world();
                worlds.entry(world).or_insert_with(|| self.loaded(world));
            }
            let loaded = |hold: &Hold| worlds.get(&hold.world()).is_none_or(|l| *l);
            self.state.chunks.retain(loaded);
        }
        let chunks = &mut self.state.chunks;
        if !held {
            chunks.remove(&hold);
        } else if chunks.len() < MAX_CHUNKS || chunks.contains(&hold) {
            chunks.insert(hold);
        } else {
            return Err(limit(format!(
                "this plugin keeps {MAX_CHUNKS} chunks loaded, its limit"
            )));
        }
        Ok(())
    }
}
