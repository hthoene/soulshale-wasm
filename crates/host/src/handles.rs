//! A guest's handles: numbers that stand for the host's item stacks, containers and chunk
//! captures. The layer translates them on every call, so a guest can name only handles it got,
//! a handle never outlives its release or its callback, and no guest reaches another's.

use std::collections::HashMap;

/// A guest's handle.
#[derive(Clone, Copy, Debug)]
struct Handle {
    kind: usize,
    host: u64,
    owned: bool,
}

/// The handles of one guest instance.
#[derive(Debug, Default)]
pub struct Handles {
    map: HashMap<u64, Handle>,
    /// The next number (never reused, so a stale number finds nothing).
    next: u64,
    /// The borrowed handles of each running callback.
    frames: Vec<Vec<u64>>,
}

impl Handles {
    /// The host handle of a guest's number of a kind.
    pub fn get(&self, kind: usize, id: u64) -> Option<u64> {
        self.map.get(&id).filter(|h| h.kind == kind).map(|h| h.host)
    }

    /// A number for a host handle: the guest's own (`owned`) or borrowed for the running
    /// callback.
    pub fn insert(&mut self, kind: usize, host: u64, owned: bool) -> u64 {
        self.next += 1;
        let id = self.next;
        self.map.insert(id, Handle { kind, host, owned });
        if !owned && let Some(frame) = self.frames.last_mut() {
            frame.push(id);
        }
        id
    }

    /// Forgets a number (its handle was released).
    pub fn remove(&mut self, kind: usize, id: u64) {
        if self.map.get(&id).is_some_and(|h| h.kind == kind) {
            self.map.remove(&id);
        }
    }

    /// A callback starts.
    pub fn push_frame(&mut self) {
        self.frames.push(Vec::new());
    }

    /// A callback ended: its borrowed handles are gone.
    pub fn pop_frame(&mut self) {
        for id in self.frames.pop().unwrap_or_default() {
            self.map.remove(&id);
        }
    }

    /// Takes every handle the guest owns (to release them), by kind and host handle.
    pub fn take_owned(&mut self) -> Vec<(usize, u64)> {
        let owned: Vec<(usize, u64)> = self
            .map
            .values()
            .filter(|h| h.owned)
            .map(|h| (h.kind, h.host))
            .collect();
        self.map.clear();
        owned
    }

    /// How many handles the guest holds.
    pub fn len(&self) -> usize {
        self.map.len()
    }
}
