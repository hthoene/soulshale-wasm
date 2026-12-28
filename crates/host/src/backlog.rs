//! What waits for a guest while a background task keeps it busy, so that the server does not: copies
//! of events that only tell it something ([`Guest::kept`]), the ends of its jobs and one missed run
//! of each repeating task. Whoever runs the guest next delivers all of it first, oldest first ([`Guest::deliver`]): a
//! task, a command or an event in a tick; when none comes, a task of the layer does.
//!
//! An event waits only when nothing in its record is a handler's to decide, and never with an item
//! stack or a container (the generator's `backlog::refused`). So nothing here can exist twice or get
//! lost on the way: the list holds plain values, and a text a handler sets too late goes nowhere.
//! Everything else goes on waiting itself, and so does what no longer fits into the list.
//!
//! An entry leaves the list before the guest gets it, under the guest's domain, so it comes once.
//! Entries of a callback the host drops go before its data is freed; the end of a job has taken that
//! data over and frees it once the guest was told. The list of a guest that stops
//! is delivered before its `disable`; a guest that crashed loses it, and the console says so.

use core::ffi::c_void;
use std::any::Any;
use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use soulshale_abi::events::event;
use soulshale_abi::{Bytes, Ctx, EventHeader, Items, Status, Str, TextOut, status};

use crate::Layer;
use crate::domain::{Hold, OwnerKey};
use crate::enter;
use crate::guest::{Bound, Guest, Pays, Phase, Status as GuestStatus};
use crate::patience::Late;
use crate::rt::{Callback, Fail};
use crate::server_wait::Wait;

/// The most entries, and the most bytes of copied records.
const MAX_ENTRIES: usize = 4096;
const MAX_BYTES: usize = 1 << 20;
/// The most bytes of the ends of reloads, which count for themselves: one can name 1,000 problems.
const MAX_RELOAD_BYTES: usize = 16 << 20;
/// The most ends of a guest's jobs that wait before it may begin no other. Those that run then (5 trim
/// jobs, a check of data packs and 32 profile lookups at most) still find room.
const MAX_ENDS: usize = 16;
/// How long the layer's own task delivers in one tick.
const TURN: Duration = Duration::from_millis(5);

/// A copy of an event record, with everything it points to.
pub struct Kept {
    record: *mut c_void,
    /// The record itself and what it points to.
    _parts: Vec<Box<dyn Any>>,
    bytes: usize,
}

// SAFETY: the copies are plain values nobody else has (the generator refuses handles and pointers
// into the server), and only the thread that took the entry out of the list uses them.
unsafe impl Send for Kept {}

/// Calls the guest's function with the end of a job.
type Tell = fn(&mut crate::guest::Entry<'_>, u32, u64, *const c_void) -> Result<(), Fail>;

/// A copy of the end of a job.
pub struct End {
    kept: Kept,
    tell: Tell,
}

impl End {
    pub fn new(kept: Kept, tell: Tell) -> End {
        End { kept, tell }
    }
}

/// The parts of a [`Kept`] while it is made.
#[derive(Default)]
pub struct Parts {
    parts: Vec<Box<dyn Any>>,
    bytes: usize,
}

impl Kept {
    /// Copies the record at `from`; `copy` lets it point to copies. None for a record older than
    /// `N`.
    ///
    /// # Safety
    /// `from` is null or a record `N` of the server, which starts with its size.
    pub unsafe fn of<N: Copy + 'static>(
        from: *const c_void,
        copy: impl FnOnce(&mut N, &mut Parts),
    ) -> Option<Kept> {
        // SAFETY: the caller's contract.
        if (unsafe { from.cast::<u32>().as_ref() }.copied()? as usize) < size_of::<N>() {
            return None;
        }
        // SAFETY: as above: at least as long as `N`.
        let mut n = unsafe { *from.cast::<N>() };
        let mut parts = Parts::default();
        copy(&mut n, &mut parts);
        let mut record = Box::new(n);
        let copied = (&raw mut *record).cast::<c_void>();
        // SAFETY: the record starts with its size. A newer server's is longer than the copy.
        unsafe { copied.cast::<u32>().write(soulshale_abi::size_of::<N>()) };
        parts.bytes += size_of::<N>();
        parts.parts.push(record);
        Some(Kept {
            record: copied,
            _parts: parts.parts,
            bytes: parts.bytes,
        })
    }
}

impl Parts {
    /// A copy of a string of the record.
    pub fn text(&mut self, s: Str) -> Str {
        let b = self.bytes(Bytes {
            ptr: s.ptr,
            len: s.len,
        });
        Str {
            ptr: b.ptr,
            len: b.len,
        }
    }

    /// A copy of bytes of the record.
    pub fn bytes(&mut self, b: Bytes) -> Bytes {
        let copy = self.list(
            Items {
                ptr: b.ptr,
                len: b.len,
            },
            |_, _| {},
        );
        Bytes {
            ptr: copy.ptr,
            len: copy.len,
        }
    }

    /// A copy of a list of the record; `each` lets an element point to copies.
    pub fn list<T: Copy + 'static>(
        &mut self,
        list: Items<T>,
        each: impl Fn(&mut T, &mut Parts),
    ) -> Items<T> {
        // SAFETY: a list of the record of the running event, valid for the callback.
        self.items(
            unsafe { crate::rt::slice(list.ptr, list.len) }.to_vec(),
            each,
        )
    }

    /// [`Parts::list`] of records that start with their size.
    pub fn records<T: Copy + 'static>(
        &mut self,
        list: Items<T>,
        each: impl Fn(&mut T, &mut Parts),
    ) -> Items<T> {
        // SAFETY: as above.
        let copy = unsafe { crate::rt::records(list.ptr, list.len) }.copied();
        self.items(copy.collect(), |v, parts| {
            // SAFETY: it starts with its size; a newer server's record is longer than the copy.
            unsafe {
                core::ptr::from_mut(v)
                    .cast::<u32>()
                    .write(soulshale_abi::size_of::<T>());
            }
            each(v, parts);
        })
    }

    fn items<T: Copy + 'static>(
        &mut self,
        mut copy: Vec<T>,
        each: impl Fn(&mut T, &mut Parts),
    ) -> Items<T> {
        for v in &mut copy {
            each(v, self);
        }
        let items = Items {
            ptr: copy.as_ptr(),
            len: copy.len(),
        };
        self.bytes += std::mem::size_of_val(copy.as_slice());
        self.parts.push(Box::new(copy));
        items
    }
}

thread_local! {
    /// A handler set a text of an event that came too late for it.
    static TEXT: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "C" fn text_too_late(_state: *mut c_void, _text: Str, _format: u32) {
    TEXT.set(true);
}

struct NoText(TextOut);
// SAFETY: it never changes, and its function uses nothing of it.
unsafe impl Sync for NoText {}

/// What stands for the `out` of an event that waits: the server has shown the text by then.
pub fn no_text(out: *const TextOut) -> *const TextOut {
    static NONE: NoText = NoText(TextOut {
        size: soulshale_abi::size_of::<TextOut>(),
        state: core::ptr::null_mut(),
        set: text_too_late,
    });
    if out.is_null() {
        out
    } else {
        &raw const NONE.0
    }
}

enum What {
    Event(Kept),
    /// The end of a reload, an event that has room of its own.
    Reload(Kept),
    /// The end of a job, with the guest's data.
    Done(End, Callback),
    /// A run of a repeating task.
    Run,
}

struct Entry {
    /// The user data the host has for the callback; 0 when it drops that by itself.
    callback: usize,
    /// The guest's function and data.
    index: u32,
    user: u64,
    what: What,
}

impl Entry {
    fn bytes(&self) -> usize {
        match &self.what {
            What::Event(kept) => kept.bytes,
            What::Reload(_) | What::Done(..) | What::Run => 0,
        }
    }

    fn reload_bytes(&self) -> usize {
        match &self.what {
            What::Reload(kept) => kept.bytes,
            _ => 0,
        }
    }
}

#[derive(Default)]
struct List {
    entries: VecDeque<Entry>,
    bytes: usize,
    /// The guest stopped.
    closed: bool,
}

/// What became of an event or a run the guest was too busy for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keep {
    /// It waits for the guest.
    Kept,
    /// The list is full.
    Full,
    /// It is none that may wait here.
    No,
    /// The guest stopped.
    Gone,
}

/// What a guest has still to hear.
#[derive(Default)]
pub struct Backlog {
    /// How many entries there are, read without the lock.
    waiting: AtomicUsize,
    list: Mutex<List>,
    /// The layer's task that delivers is scheduled.
    scheduled: AtomicBool,
    told_full: AtomicBool,
    told_text: AtomicBool,
}

impl Backlog {
    fn list(&self) -> MutexGuard<'_, List> {
        self.list.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_empty(&self) -> bool {
        self.waiting.load(Ordering::SeqCst) == 0
    }

    fn push(&self, entry: Entry) -> Keep {
        let mut list = self.list();
        if list.closed {
            return Keep::Gone;
        }
        // A task that missed several runs makes up for one.
        let same = |e: &Entry| e.callback == entry.callback && matches!(e.what, What::Run);
        if matches!(entry.what, What::Run) && list.entries.iter().any(same) {
            return Keep::Kept;
        }
        let bytes = list.bytes.saturating_add(entry.bytes());
        let full = match &entry.what {
            What::Event(_) | What::Run => list.entries.len() >= MAX_ENTRIES || bytes > MAX_BYTES,
            What::Reload(kept) => {
                let others: usize = list.entries.iter().map(Entry::reload_bytes).sum();
                others.saturating_add(kept.bytes) > MAX_RELOAD_BYTES
            }
            What::Done(..) => false,
        };
        if full {
            return Keep::Full;
        }
        list.bytes = bytes;
        list.entries.push_back(entry);
        self.waiting.fetch_add(1, Ordering::SeqCst);
        Keep::Kept
    }

    /// Takes the oldest entry; the caller holds the domain of the guest's main instance.
    fn pop(&self) -> Option<Entry> {
        let mut list = self.list();
        let entry = list.entries.pop_front()?;
        list.bytes -= entry.bytes();
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        Some(entry)
    }

    /// Takes out what waits for a callback the host drops.
    pub fn forget(&self, callback: usize) {
        if self.is_empty() {
            return;
        }
        let mut list = self.list();
        let before = list.entries.len();
        list.entries.retain(|e| e.callback != callback);
        list.bytes = list.entries.iter().map(Entry::bytes).sum();
        self.waiting
            .fetch_sub(before - list.entries.len(), Ordering::SeqCst);
    }

    /// How many ends of jobs wait.
    fn ends(&self) -> usize {
        if self.is_empty() {
            return 0;
        }
        let done = |e: &&Entry| matches!(e.what, What::Done(..));
        self.list().entries.iter().filter(done).count()
    }

    /// Ends the list; how many entries it had.
    fn close(&self) -> usize {
        let mut list = self.list();
        list.closed = true;
        list.bytes = 0;
        self.waiting.store(0, Ordering::SeqCst);
        std::mem::take(&mut list.entries).len()
    }
}

impl Guest {
    /// Keeps an event for the guest, whose handler `cb` (`user` for the host) could not run.
    pub fn keep_event(
        self: &Arc<Self>,
        cb: &Callback,
        user: *mut c_void,
        event: *const EventHeader,
        busy: bool,
    ) -> Keep {
        // SAFETY: null or the host's record of the running event.
        let Some(kind) = unsafe { event.as_ref() }.map(|e| e.kind) else {
            return Keep::No;
        };
        if !self.kept.contains(&kind) {
            return Keep::No;
        }
        let Some(kept) = crate::glue::keep_event(event) else {
            return Keep::Full;
        };
        let what = if kind == event::RESOURCES_RELOAD_FINISH {
            What::Reload(kept)
        } else {
            What::Event(kept)
        };
        let keep = self.keep(cb, user, what);
        if busy && keep == Keep::Kept {
            let name = crate::guard::event_name(kind);
            self.tell_late(&format!("it gets {name} later"));
        }
        keep
    }

    /// Keeps the end of a job, with the callback `owner` that has the guest's data; false when the
    /// guest stopped.
    pub fn keep_end(self: &Arc<Self>, owner: Callback, end: End) -> bool {
        let entry = Entry {
            callback: 0,
            index: owner.fns.first().copied().unwrap_or(0),
            user: owner.user,
            what: What::Done(end, owner),
        };
        let keep = self.backlog.push(entry) == Keep::Kept;
        if keep {
            self.tell_late("it hears later how a job it began ended");
            self.deliver_soon();
        }
        keep
    }

    /// Refuses another job while too many ends wait.
    pub fn room_for_end(&self) -> Result<(), Fail> {
        if self.backlog.ends() < MAX_ENDS {
            return Ok(());
        }
        Err(crate::quota::limit(format!(
            "the ends of {MAX_ENDS} jobs of this plugin wait until its background task \
             returns"
        )))
    }

    /// Keeps one run of the repeating task `cb` (`user` for the host).
    pub fn keep_task(self: &Arc<Self>, cb: &Callback, user: *mut c_void) -> Keep {
        let keep = self.keep(cb, user, What::Run);
        if keep == Keep::Kept {
            self.tell_late("a repeating task of it runs later");
        }
        keep
    }

    fn keep(self: &Arc<Self>, cb: &Callback, user: *mut c_void, what: What) -> Keep {
        // Only the main instance has a background task that keeps it busy, and it would skip what
        // the instance of a world registered.
        if matches!(cb.bound, Bound::Instance(OwnerKey::World(_))) {
            return Keep::Kept;
        }
        let entry = Entry {
            callback: user.addr(),
            index: cb.fns.first().copied().unwrap_or(0),
            user: cb.user,
            what,
        };
        let keep = self.backlog.push(entry);
        match keep {
            Keep::Kept => self.deliver_soon(),
            Keep::Full if !self.backlog.told_full.swap(true, Ordering::Relaxed) => {
                crate::native::warn(&format!(
                    "{}: too much waits for it while its background task runs ({MAX_ENTRIES} \
                     events or {} MiB), so the server waits for it with the next events (said once)",
                    self.id,
                    MAX_BYTES >> 20
                ));
            }
            Keep::Full | Keep::No | Keep::Gone => {}
        }
        keep
    }

    /// Delivers what waits, oldest first and each entry as a call of its own, until `end`. The
    /// thread holds the domains of `hold` with that of the main instance.
    pub fn deliver(&self, layer: &Layer, (ctx, hold): (Ctx, Hold), end: Option<Instant>) {
        if self.backlog.is_empty() {
            return;
        }
        let Some(slot) = self.slot(OwnerKey::Global) else {
            return;
        };
        // It runs on this thread already.
        let Ok(mut store) = slot.store.try_lock() else {
            return;
        };
        let phase = Phase::of(layer, (OwnerKey::Global, hold), ctx);
        while !matches!(self.status(), GuestStatus::Red | GuestStatus::Removed) {
            let Some(entry) = self.backlog.pop() else {
                return;
            };
            TEXT.set(false);
            if entry.index != 0 {
                // A handler that fails has said so in the log; one that crashed ends the loop.
                let _ = self.run(&mut store, &slot, ctx, (phase, Pays::Itself), |e| {
                    let (index, user) = (entry.index, entry.user);
                    match &entry.what {
                        What::Event(kept) | What::Reload(kept) => {
                            crate::glue::call::event_fn(e, index, user, kept.record.cast())
                        }
                        What::Done(end, _) => (end.tell)(e, index, user, end.kept.record),
                        What::Run => crate::glue::call::task_fn(e, index, user),
                    }
                });
            }
            if let What::Done(_, owner) = &entry.what {
                owner.free();
            }
            if TEXT.take() && !self.backlog.told_text.swap(true, Ordering::Relaxed) {
                crate::native::warn(&format!(
                    "{}: it set the message of an event that came late, after the server had shown \
                     it: nothing changed (said once)",
                    self.id
                ));
            }
            if end.is_some_and(|end| Instant::now() >= end) {
                return;
            }
        }
    }

    /// Lets a task of the layer deliver what waits from the next tick on, if something does.
    pub fn deliver_soon(self: &Arc<Self>) {
        let Some(layer) = crate::layer() else { return };
        if self.backlog.is_empty() || self.backlog.scheduled.swap(true, Ordering::AcqRel) {
            return;
        }
        let user = Box::into_raw(Box::new(Arc::downgrade(self))).cast();
        if !layer.schedule(
            soulshale_abi::owner::GLOBAL,
            1,
            deliver_next,
            user,
            Some(drop_guest),
        ) {
            // The next call of the guest delivers.
            self.backlog.scheduled.store(false, Ordering::Release);
            // SAFETY: made above; the server refused the task and did not take it.
            unsafe { drop_guest(user) };
        }
    }

    /// Delivers for one turn when the guest is free.
    fn deliver_turn(self: &Arc<Self>, layer: &Layer, ctx: Ctx) {
        self.backlog.scheduled.store(false, Ordering::Release);
        if !self.runs() {
            return;
        }
        // While its task runs there is nothing to wait for.
        if !self.main.is_others() {
            let hold = layer.hold_now(ctx);
            let who = (hold, self.child(), Late::Fails);
            if let Ok(_held) = enter::domains(layer, self, who, &mut Wait::new(ctx)) {
                self.deliver(layer, (ctx, hold), Some(Instant::now() + TURN));
            }
            // What the ends of jobs held.
            self.free_if_idle(OwnerKey::Global);
        }
        self.deliver_soon();
    }

    /// Delivers all that waits and ends the list, before the guest's last calls.
    pub fn end_backlog(&self, layer: &Layer, ctx: Ctx) {
        if !self.backlog.is_empty() && self.status() != GuestStatus::Red {
            let hold = layer.hold_now(ctx);
            let who = (hold, self.child(), Late::Waits);
            if let Ok(_held) = enter::domains(layer, self, who, &mut Wait::new(ctx)) {
                self.deliver(layer, (ctx, hold), None);
            }
        }
        self.drop_backlog();
    }

    /// Ends the list; the console says what the guest did not hear.
    pub fn drop_backlog(&self) {
        let left = self.backlog.close();
        if left > 0 {
            crate::native::warn(&format!(
                "{}: {left} events and task runs that waited for it are gone with it",
                self.id
            ));
        }
    }
}

unsafe extern "C" fn deliver_next(user: *mut c_void, ctx: Ctx) -> Status {
    // SAFETY: the guest of `deliver_soon`, alive until `drop_guest`.
    let guest = unsafe { user.cast::<Weak<Guest>>().as_ref() }.and_then(Weak::upgrade);
    if let (Some(guest), Some(layer)) = (guest, crate::layer()) {
        return crate::guard("delivering what waited for a plugin", || {
            crate::rt::as_guest(ctx, guest.child(), || guest.deliver_turn(layer, ctx));
            status::OK
        });
    }
    status::OK
}

unsafe extern "C" fn drop_guest(user: *mut c_void) {
    // SAFETY: made by `deliver_soon`; dropped once.
    drop(unsafe { Box::from_raw(user.cast::<Weak<Guest>>()) });
}
