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
    /// The bytes the server keeps for it.
    bytes: usize,
}

/// The handles of one guest instance.
#[derive(Debug, Default)]
pub struct Handles {
    map: HashMap<u64, Handle>,
    /// The next number (never reused, so a stale number finds nothing).
    next: u64,
    /// The borrowed handles of each running callback.
    frames: Vec<Vec<u64>>,
    /// The bytes the server keeps for all of them.
    bytes: usize,
    /// The bytes of the stacks put into containers, by container and slot.
    slots: HashMap<u64, HashMap<u32, usize>>,
}

impl Handles {
    /// The host handle of a guest's number of a kind.
    pub fn get(&self, kind: usize, id: u64) -> Option<u64> {
        self.map.get(&id).filter(|h| h.kind == kind).map(|h| h.host)
    }

    /// A number for a host handle: the guest's own (`owned`) or borrowed for the running
    /// callback; the server keeps `bytes` for it.
    pub fn insert(&mut self, kind: usize, host: u64, owned: bool, bytes: usize) -> u64 {
        self.next += 1;
        let id = self.next;
        let handle = Handle {
            kind,
            host,
            owned,
            bytes,
        };
        self.map.insert(id, handle);
        self.bytes = self.bytes.saturating_add(bytes);
        if !owned && let Some(frame) = self.frames.last_mut() {
            frame.push(id);
        }
        id
    }

    /// The number the running callback borrowed a host handle under.
    pub fn borrowed(&self, kind: usize, host: u64) -> Option<u64> {
        let ids = self.frames.last()?;
        let same = |id: &&u64| {
            let handle = self.map.get(id);
            handle.is_some_and(|h| h.kind == kind && h.host == host)
        };
        ids.iter().find(same).copied()
    }

    /// Forgets a number (its handle was released).
    pub fn remove(&mut self, kind: usize, id: u64) {
        if self.map.get(&id).is_some_and(|h| h.kind == kind) {
            self.forget(id);
        }
    }

    fn forget(&mut self, id: u64) {
        let handle = self.map.remove(&id).map_or(0, |h| h.bytes);
        let slots: usize = self
            .slots
            .remove(&id)
            .map_or(0, |slots| slots.values().sum());
        self.bytes = self.bytes.saturating_sub(handle + slots);
    }

    /// The host handle of one the guest owns.
    pub fn owned(&self, kind: usize, id: u64) -> Option<u64> {
        let handle = self.map.get(&id)?;
        (handle.owned && handle.kind == kind).then_some(handle.host)
    }

    /// Changes the bytes the server keeps for a handle.
    pub fn weigh(&mut self, id: u64, bytes: usize) {
        if let Some(h) = self.map.get_mut(&id) {
            let before = std::mem::replace(&mut h.bytes, bytes);
            self.bytes = self.bytes.saturating_sub(before).saturating_add(bytes);
        }
    }

    /// Changes the bytes of the stack in a container's slot.
    pub fn weigh_slot(&mut self, container: u64, slot: u32, bytes: usize) {
        let slots = self.slots.entry(container).or_default();
        let before = slots.insert(slot, bytes).unwrap_or(0);
        self.bytes = self.bytes.saturating_sub(before).saturating_add(bytes);
    }

    /// The bytes the server keeps for all of them.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// A callback starts.
    pub fn push_frame(&mut self) {
        self.frames.push(Vec::new());
    }

    /// A callback ended: its borrowed handles are gone.
    pub fn pop_frame(&mut self) {
        for id in self.frames.pop().unwrap_or_default() {
            self.forget(id);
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
        self.slots.clear();
        self.bytes = 0;
        owned
    }

    /// How many handles the guest holds.
    pub fn len(&self) -> usize {
        self.map.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_what_the_server_keeps() {
        let mut handles = Handles::default();
        let stack = handles.insert(0, 1, true, 100);
        let container = handles.insert(1, 2, true, 1000);
        handles.weigh(stack, 300);
        handles.weigh_slot(container, 4, 50);
        handles.weigh_slot(container, 4, 70);
        assert_eq!(handles.bytes(), 1370);
        // Borrowed handles go with their callback.
        handles.push_frame();
        handles.insert(0, 3, false, 0);
        handles.pop_frame();
        assert_eq!((handles.len(), handles.bytes()), (2, 1370));
        handles.remove(1, container);
        assert_eq!(handles.bytes(), 300);
        assert_eq!(handles.take_owned(), [(0, 1)]);
        assert_eq!(handles.bytes(), 0);
    }
}
