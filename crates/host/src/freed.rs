//! The guests' data of callbacks the host freed (ended tasks, removed handlers). Freeing it is
//! guest code, and the thread that ends a callback is often a tick's, while the guest runs on
//! another thread. So freeing never waits: the data goes into a list, which this thread works off
//! when the guest is idle, else whoever runs the guest next, after its own call.
//!
//! An entry is taken from the list before the guest frees it, so nothing is freed twice. When the
//! guest stops or crashed, the list ends: its data goes with the memory of the instances.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use wasmtime::Store;

use crate::domain::OwnerKey;
use crate::enter;
use crate::guest::{Bound, Guest, Pays, Phase, Slot, Status};
use crate::rt::Callback;
use crate::state::State;

/// How many are freed in one entry, which has one deadline.
const BATCH: usize = 64;

/// The data one callback had: the guest's function that frees it, and what it frees.
#[derive(Clone, Copy, Debug)]
struct Data {
    index: u32,
    user: u64,
}

/// The data a guest has still to free.
#[derive(Debug, Default)]
pub struct Freed {
    /// How many entries `lists` has, read without its lock.
    waiting: AtomicUsize,
    lists: Mutex<Lists>,
}

#[derive(Debug, Default)]
struct Lists {
    /// By the instance whose data it is.
    of: HashMap<OwnerKey, VecDeque<Data>>,
    /// The guest stopped.
    closed: bool,
}

impl Freed {
    /// Adds an entry; false when the guest stopped.
    fn push(&self, key: OwnerKey, data: Data) -> bool {
        let mut lists = self.lists.lock().unwrap_or_else(PoisonError::into_inner);
        if lists.closed {
            return false;
        }
        lists.of.entry(key).or_default().push_back(data);
        self.waiting.fetch_add(1, Ordering::SeqCst);
        true
    }

    /// Whether nothing waits.
    fn is_empty(&self) -> bool {
        self.waiting.load(Ordering::SeqCst) == 0
    }

    fn len(&self, key: OwnerKey) -> usize {
        let lists = self.lists.lock().unwrap_or_else(PoisonError::into_inner);
        lists.of.get(&key).map_or(0, VecDeque::len)
    }

    /// Takes the oldest entries of an instance, at most `most`.
    fn take(&self, key: OwnerKey, most: usize) -> Vec<Data> {
        let mut lists = self.lists.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(list) = lists.of.get_mut(&key) else {
            return Vec::new();
        };
        let batch: Vec<Data> = list.drain(..most.min(list.len())).collect();
        self.waiting.fetch_sub(batch.len(), Ordering::SeqCst);
        batch
    }

    /// Ends the list; how many entries it had.
    fn close(&self) -> usize {
        let mut lists = self.lists.lock().unwrap_or_else(PoisonError::into_inner);
        lists.closed = true;
        lists.of.clear();
        self.waiting.swap(0, Ordering::SeqCst)
    }
}

impl Guest {
    /// Lets the guest free the data of `cb`, which the host freed, with its function `index`:
    /// now when it is idle, else soon. Never waits.
    pub fn free_later(self: &Arc<Self>, cb: &Callback, index: u32) {
        // Paused, it frees the data when it runs again.
        if matches!(self.status(), Status::Red | Status::Removed) {
            return;
        }
        // The data is of the instance that registered it.
        let key = match cb.bound {
            Bound::Instance(key) => key,
            Bound::Any | Bound::Template(_) => OwnerKey::Global,
        };
        // It counts as a callback until it is freed, so the list has a limit.
        self.callbacks.fetch_add(1, Ordering::Relaxed);
        let user = cb.user;
        if self.freed.push(key, Data { index, user }) {
            self.free_if_idle(key);
        } else {
            self.callbacks.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// Frees what waits for the instance of `key` when nobody runs it or waits for it.
    pub fn free_if_idle(&self, key: OwnerKey) {
        if self.freed.is_empty() {
            return;
        }
        let Some(layer) = crate::layer() else { return };
        let Some(_held) = enter::idle_domains(layer, self, key) else {
            return;
        };
        let Some(slot) = self.slot(key) else { return };
        let Ok(mut store) = slot.store.try_lock() else {
            return;
        };
        let phase = match key {
            OwnerKey::World(_) => Phase::World,
            OwnerKey::Global => Phase::Background,
        };
        self.free_data(&mut store, &slot, key, phase);
    }

    /// Frees data that waits for an instance this thread runs: half of a long list, so that a
    /// tick does not pay for all of it and the list still ends.
    pub fn free_data(&self, store: &mut Store<State>, slot: &Slot, key: OwnerKey, phase: Phase) {
        if self.freed.is_empty() {
            return;
        }
        let mut left = (self.freed.len(key) / 2).max(BATCH);
        while left > 0 && self.runs() {
            let batch = self.freed.take(key, left.min(BATCH));
            if batch.is_empty() {
                return;
            }
            left -= batch.len();
            // A failure is a crash: the rest goes with the instance.
            let _ = self.run(
                store,
                slot,
                core::ptr::null_mut(),
                (phase, Pays::Itself),
                |e| {
                    batch
                        .iter()
                        .try_for_each(|d| crate::glue::call::drop_fn(e, d.index, d.user))
                },
            );
            self.callbacks.fetch_sub(batch.len(), Ordering::Relaxed);
        }
    }

    /// Ends the list of a guest that runs no more.
    pub fn end_freed(&self) {
        let left = self.freed.close();
        self.callbacks.fetch_sub(left, Ordering::Relaxed);
    }

    /// Whether it takes calls.
    pub fn runs(&self) -> bool {
        matches!(self.status(), Status::Loading | Status::Enabled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entry_is_taken_once_or_ends_with_the_list() {
        const EACH: u64 = 5_000;
        let freed = Freed::default();
        let taken = Mutex::new(Vec::new());
        let refused = AtomicUsize::new(0);
        let ended = std::thread::scope(|s| {
            for thread in 0..3 {
                let (freed, refused) = (&freed, &refused);
                s.spawn(move || {
                    for i in 0..EACH {
                        let user = thread * EACH + i;
                        if !freed.push(OwnerKey::World(0), Data { index: 1, user }) {
                            refused.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                });
            }
            for _ in 0..2 {
                s.spawn(|| {
                    for _ in 0..200 {
                        let batch = freed.take(OwnerKey::World(0), 40);
                        let mut taken = taken.lock().unwrap_or_else(PoisonError::into_inner);
                        taken.extend(batch.iter().map(|d| d.user));
                    }
                });
            }
            s.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(1));
                freed.close()
            })
            .join()
            .unwrap_or(0)
        });
        let mut taken = taken.into_inner().unwrap_or_else(PoisonError::into_inner);
        let count = taken.len();
        taken.sort_unstable();
        taken.dedup();
        assert_eq!(taken.len(), count, "nothing is freed twice");
        let all = count + ended + refused.load(Ordering::Relaxed);
        assert_eq!(all as u64, 3 * EACH);
        assert!(freed.is_empty() && freed.take(OwnerKey::World(0), 1).is_empty());
    }
}
