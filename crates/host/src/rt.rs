//! What the generated glue builds on: the conversion trait, failures, the conversion context of
//! a call ([`Cx`]), host calls, callbacks into guests and event dispatch.

use core::ffi::c_void;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use soulshale_abi::{
    ByteSink, Bytes, Ctx, EventHeader, Items, ItemsMut, ListSink, PluginId, Status, StrBuf,
    scheduler::{TaskFn, TaskSpec},
    status,
};
use wasmtime::StoreContextMut;
use wasmtime::component::{
    ComponentExportIndex, ComponentNamedList, ComponentType, Instance, Lift, LinkerInstance, Lower,
    TypedFunc,
};

use crate::backlog::Keep;
use crate::enter::Order;
use crate::glue::{Error, Exports, HANDLE_NONE};
use crate::guest::{Bound, Guest};
use crate::joins::Start;
use crate::patience::Late;
use crate::quota;
use crate::shared::Kind;
use crate::state::{Raw, State};

pub use crate::guest::Entry;
pub use crate::native::interface;
pub use crate::quota::Hold;

/// A WIT record and its native record.
pub trait Convert: Sized {
    /// The native record.
    type Native: Copy;
    /// The native record of this value; its strings and lists borrow from `self` and `cx`.
    fn to_native(&self, cx: &mut Cx<'_>) -> Result<Self::Native, Fail>;
    /// The value of a native record.
    fn from_native(n: &Self::Native, cx: &mut Cx<'_>) -> Result<Self, Fail>;
    /// Writes the plain fields (and the elements of filled lists) into `n`.
    fn write_back(&self, n: &mut Self::Native, cx: &mut Cx<'_>) -> Result<(), Fail>;
    /// Whether the plain fields of two native records differ (the guest side uses it).
    #[allow(
        dead_code,
        reason = "generated for both sides; the guest adapter uses it"
    )]
    fn changed(a: &Self::Native, b: &Self::Native) -> bool;
}

/// A record of the packed event path: packed into one block (see the generator's `packed`).
pub trait Packed: Convert {
    /// Appends the packed native record.
    fn pack(n: &Self::Native, cx: &mut Cx<'_>, buf: &mut Vec<u8>) -> Result<(), Fail>;
}

/// A scalar of the packed encoding.
pub trait Put: Copy {
    /// Appends it, little-endian.
    fn put(self, buf: &mut Vec<u8>);
}

macro_rules! put_le {
    ($($t:ty),*) => {$(
        impl Put for $t {
            fn put(self, buf: &mut Vec<u8>) {
                buf.extend_from_slice(&self.to_le_bytes());
            }
        }
    )*};
}
put_le!(u8, u16, u32, u64, i8, i16, i32, i64, f32, f64);

impl Put for bool {
    fn put(self, buf: &mut Vec<u8>) {
        buf.push(u8::from(self));
    }
}

/// Packs a scalar.
pub fn put<T: Put>(buf: &mut Vec<u8>, v: T) {
    v.put(buf);
}

/// Packs a length. A guest has 32-bit memory: a longer one cannot reach it, and the guest
/// refuses the block.
pub fn put_len(buf: &mut Vec<u8>, len: usize) {
    u32::try_from(len).unwrap_or(u32::MAX).put(buf);
}

/// Packs a string: its length and its bytes.
///
/// # Safety
/// `s` is valid for the call.
pub unsafe fn put_str(buf: &mut Vec<u8>, s: soulshale_abi::Str) {
    // SAFETY: the caller's contract.
    let bytes = unsafe { slice(s.ptr, s.len) };
    put_len(buf, bytes.len());
    buf.extend_from_slice(bytes);
}

/// Packs bytes: their length and the bytes.
///
/// # Safety
/// `b` is valid for the call.
pub unsafe fn put_bytes(buf: &mut Vec<u8>, b: Bytes) {
    // SAFETY: the caller's contract.
    let bytes = unsafe { slice(b.ptr, b.len) };
    put_len(buf, bytes.len());
    buf.extend_from_slice(bytes);
}

/// A failed call: a status code and the reason.
#[derive(Clone, Debug)]
pub struct Fail {
    /// The status.
    pub code: Status,
    /// The reason.
    pub message: String,
    /// The guest could not run, so it decided nothing ([`crate::enter::refused`]).
    pub refused: bool,
    /// It could not run since a background task kept it busy for too long ([`Late`]).
    pub late: bool,
    /// The guest was not asked, and nothing is wrong with it ([`Fail::skipped`]).
    pub skipped: bool,
}

impl Fail {
    /// A failure with a status and a reason.
    pub fn new(code: Status, message: impl Into<String>) -> Fail {
        Fail {
            code,
            message: message.into(),
            refused: false,
            late: false,
            skipped: false,
        }
    }

    /// A callback the guest was not asked for: it runs already on this thread, or the callback
    /// belongs to another instance. `OK` for one that only tells the guest something; one that
    /// answers fails ([`answered`]).
    pub fn skipped(why: &str) -> Fail {
        Fail {
            skipped: true,
            ..Fail::new(status::OK, why)
        }
    }

    /// `UNSUPPORTED` for `what`.
    pub fn unsupported(what: &str) -> Fail {
        Fail::new(
            status::UNSUPPORTED,
            format!("not supported for WebAssembly plugins: {what}"),
        )
    }

    /// `INVALID_ARGUMENT` with the reason.
    pub fn invalid(why: &str) -> Fail {
        Fail::new(status::INVALID_ARGUMENT, why)
    }

    /// `UNSUPPORTED`: the guest lacks an export (built against an older ABI).
    pub fn missing(export: &str) -> Fail {
        Fail::new(
            status::UNSUPPORTED,
            format!(
                "the plugin does not export `{export}` (build it again with this layer's adapter)"
            ),
        )
    }
}

impl From<Error> for Fail {
    fn from(e: Error) -> Fail {
        Fail::new(e.code, e.message)
    }
}

impl From<Fail> for Error {
    fn from(f: Fail) -> Error {
        Error {
            code: f.code,
            message: f.message,
        }
    }
}

thread_local! {
    /// Callbacks made during a registering call that the host has not dropped yet.
    static PENDING: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    /// The context of the layer's own callback that runs on this thread ([`as_layer`]).
    static LAYERS: Cell<Ctx> = const { Cell::new(core::ptr::null_mut()) };
}

/// Runs `f` in a callback of the layer itself, with the context `ctx`: the server takes what a guest
/// does through it for the layer's ([`Cx::own_ctx`]).
pub fn as_layer<R>(ctx: Ctx, f: impl FnOnce() -> R) -> R {
    struct Restore(Ctx);
    impl Drop for Restore {
        fn drop(&mut self) {
            LAYERS.set(self.0);
        }
    }
    let _restore = Restore(LAYERS.replace(ctx));
    f()
}

/// A guest's registered callback: the native user data of a registration record.
pub struct Callback {
    /// The guest.
    pub guest: Arc<Guest>,
    /// The guest's function indices, in the record's field order.
    pub fns: Vec<u32>,
    /// The guest's user data.
    pub user: u64,
    /// The index of the `drop` function in `fns`.
    pub drop: Option<usize>,
    /// Which instance it belongs to.
    pub bound: Bound,
    /// The ticks between the runs of a task; 0 for one that runs once.
    pub period: u64,
    /// Another callback took over the guest's data ([`task`]): dropping this one frees nothing.
    moved: AtomicBool,
}

impl Callback {
    /// A callback of `guest`, counted with its others.
    pub fn new(
        guest: Arc<Guest>,
        fns: &[u32],
        user: u64,
        drop: Option<usize>,
        bound: Bound,
    ) -> Result<Callback, Fail> {
        let before = guest.callbacks.fetch_add(1, Ordering::Relaxed);
        // Made before the check: its drop counts it back.
        let callback = Callback {
            guest,
            fns: fns.to_vec(),
            user,
            drop,
            bound,
            period: 0,
            moved: AtomicBool::new(false),
        };
        if before >= quota::MAX_CALLBACKS {
            return Err(quota::limit(format!(
                "this plugin has {} callbacks (handlers, tasks, commands), its limit",
                quota::MAX_CALLBACKS
            )));
        }
        Ok(callback)
    }

    /// Lets the guest free its data of this one ([`Guest::free_later`]).
    pub fn free(&self) {
        if let Some(index) = self.drop.and_then(|i| self.fns.get(i)).copied()
            && index != 0
        {
            let free = AssertUnwindSafe(|| self.guest.free_later(self, index));
            let _ = std::panic::catch_unwind(free);
        }
    }

    /// One that takes over the guest's data of this one, which the host drops next.
    fn heir(&self) -> Callback {
        self.guest.callbacks.fetch_add(1, Ordering::Relaxed);
        Callback {
            guest: Arc::clone(&self.guest),
            fns: self.fns.clone(),
            user: self.user,
            drop: self.drop,
            bound: self.bound,
            period: 0,
            moved: AtomicBool::new(false),
        }
    }
}

impl Drop for Callback {
    fn drop(&mut self) {
        self.guest.callbacks.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The conversion context of one call: the guest's state, what the call keeps alive, and
/// whether handles from the host are the guest's own (results) or borrowed (callback
/// arguments).
pub struct Cx<'a> {
    /// The guest instance's state.
    pub(crate) state: &'a mut State,
    keep: Vec<Box<dyn Any>>,
    owned: bool,
    /// Whether it asks for a part of the running callback's record: what it gets again keeps
    /// its number, so that asking again and again takes no room.
    again: bool,
    /// [`Callback::period`] of the task it schedules.
    pub(crate) period: u64,
    pending: Vec<usize>,
}

impl<'a> Cx<'a> {
    /// A context over a guest's state.
    pub(crate) fn new(state: &'a mut State, owned: bool) -> Cx<'a> {
        Cx {
            state,
            keep: Vec::new(),
            owned,
            again: false,
            period: 0,
            pending: Vec::new(),
        }
    }

    /// The host handle of a guest's handle.
    pub fn handle_to_native(&self, kind: usize, id: u64) -> Result<u64, Fail> {
        if HANDLE_NONE.get(kind).copied().flatten() == Some(id) {
            return Ok(id);
        }
        self.state.handles.get(kind, id).ok_or_else(|| {
            Fail::new(
                status::NOT_FOUND,
                "a handle this plugin does not hold (released, or borrowed by a callback that ended)",
            )
        })
    }

    /// The guest's handle of a host handle (its own for results, borrowed for the callback
    /// in callback arguments).
    pub fn handle_from_native(&mut self, kind: usize, host: u64) -> u64 {
        if HANDLE_NONE.get(kind).copied().flatten() == Some(host) {
            return host;
        }
        if self.again
            && let Some(id) = self.state.handles.borrowed(kind, host)
        {
            return id;
        }
        let bytes = if self.owned {
            self.host_bytes(kind, host)
        } else {
            0
        };
        self.state.handles.insert(kind, host, self.owned, bytes)
    }

    /// A handle the call released.
    pub fn consumed(&mut self, kind: usize, id: u64) {
        self.state.handles.remove(kind, id);
    }

    /// A list kept until the call is over.
    pub fn items<T: 'static>(&mut self, v: Vec<T>) -> Items<T> {
        let items = Items {
            ptr: v.as_ptr(),
            len: v.len(),
        };
        self.keep.push(Box::new(v));
        items
    }

    /// A list the callee may change, kept until the call is over.
    pub fn items_mut<T: 'static>(&mut self, mut v: Vec<T>) -> ItemsMut<T> {
        let items = ItemsMut {
            ptr: v.as_mut_ptr(),
            len: v.len(),
        };
        self.keep.push(Box::new(v));
        items
    }

    /// A byte sink a guest passes in a record: buffered under its slot, taken with
    /// `take-bytes` after the call.
    pub fn buffer_sink(&mut self, slot: u32) -> *const ByteSink {
        if slot == 0 {
            return core::ptr::null();
        }
        let buffer = self.state.buffers.entry(slot).or_default();
        buffer.clear();
        let state: *mut Vec<u8> = &raw mut **buffer;
        let sink = Box::new(ByteSink {
            size: soulshale_abi::size_of::<ByteSink>(),
            state: state.cast(),
            write: buffer_write,
        });
        let p: *const ByteSink = &raw const *sink;
        self.keep.push(sink);
        p
    }

    /// The slot of an out record a callback passes (0 for none), valid during the callback.
    pub fn out_slot(&mut self, kind: usize, ptr: *const c_void) -> u32 {
        if ptr.is_null() {
            return 0;
        }
        let Some(frame) = self.state.frames.last() else {
            return 0;
        };
        let start = frame.outs;
        let slots = self.state.outs.get(start..).unwrap_or_default();
        if let Some(i) = slots.iter().position(|(k, p)| *k == kind && p.0 == ptr) {
            return u32::try_from(i + 1).unwrap_or(0);
        }
        self.state.outs.push((kind, crate::state::Raw(ptr)));
        u32::try_from(self.state.outs.len().saturating_sub(start)).unwrap_or(0)
    }

    /// The out record of a slot of the running callback.
    pub fn out(&self, kind: usize, slot: u32) -> Result<*const c_void, Fail> {
        let index = (slot as usize).checked_sub(1);
        self.state
            .frames
            .last()
            .and_then(|f| index.and_then(|i| self.state.outs.get(f.outs.saturating_add(i))))
            .filter(|(k, _)| *k == kind)
            .map(|(_, p)| p.0)
            .ok_or_else(|| {
                Fail::new(
                    status::WRONG_PHASE,
                    "no out slot of the running callback (slots are valid during their callback)",
                )
            })
    }

    /// The native user data of a registration record's callbacks. The host never says when it
    /// is done with one that has no `drop` (a command): such a callback stays until the guest
    /// stops, and the same one is used again, so adding and removing a command does not grow.
    pub fn callback(
        &mut self,
        fns: &[u32],
        user: u64,
        drop: Option<usize>,
    ) -> Result<*mut c_void, Fail> {
        if let Some(replay) = self.state.replay.as_mut() {
            replay.users.insert(self.state.seq, (fns.to_vec(), user));
            return Ok(core::ptr::null_mut());
        }
        let guest = self
            .state
            .guest
            .upgrade()
            .ok_or_else(|| Fail::new(status::DISABLED, "the plugin is being removed"))?;
        let bound = if !guest.per_owner() {
            Bound::Any
        } else if self.state.template {
            Bound::Template(self.state.seq)
        } else {
            Bound::Instance(self.state.owner)
        };
        if drop.is_none() {
            return guest.shared_callback(Kind::Lasting, fns, user, bound);
        }
        let mut callback = Callback::new(guest, fns, user, drop, bound)?;
        callback.period = self.period;
        let b = Box::into_raw(Box::new(callback)) as usize;
        PENDING.with_borrow_mut(|p| p.push(b));
        self.pending.push(b);
        Ok(b as *mut c_void)
    }

    /// The user data of a callback the host keeps without dropping it until the plugin is
    /// disabled (a chat renderer): one per functions, data and instance, freed when the guest
    /// stops, so setting the same one again does not grow.
    pub fn kept_callback(&mut self, fns: &[u32], user: u64) -> Result<*mut c_void, Fail> {
        let guest = self
            .state
            .guest
            .upgrade()
            .ok_or_else(|| Fail::new(status::DISABLED, "the plugin is being removed"))?;
        let bound = if !guest.per_owner() {
            Bound::Any
        } else if self.state.template {
            Bound::Template(self.state.seq)
        } else {
            Bound::Instance(self.state.owner)
        };
        guest.shared_callback(Kind::Kept, fns, user, bound)
    }

    /// Refuses a job while the ends of too many others wait for this guest: they all come later.
    pub fn room_for_end(&self) -> Result<(), Fail> {
        match self.state.guest.upgrade() {
            Some(guest) => guest.room_for_end(),
            None => Ok(()),
        }
    }

    /// The player of a callback, null for none: the all-zero UUID for a guest that knows it.
    ///
    /// # Safety
    /// `player` is null or valid for the call.
    pub unsafe fn player<'p>(
        &self,
        player: *const soulshale_abi::Uuid,
    ) -> Result<&'p soulshale_abi::Uuid, Fail> {
        static NONE: soulshale_abi::Uuid = soulshale_abi::Uuid::from_u128(0);
        // SAFETY: the caller's contract.
        if let Some(player) = unsafe { player.as_ref() } {
            return Ok(player);
        }
        let guest = self.state.guest.upgrade();
        if guest.is_some_and(|g| g.knows_no_player()) {
            return Ok(&NONE);
        }
        Err(Fail::invalid(
            "the plugin was built with an SDK that does not know callbacks without a player",
        ))
    }

    /// The running callback's context.
    pub fn ctx(&self) -> Result<Ctx, Fail> {
        match self.state.frames.last() {
            Some(f) if !f.ctx.0.is_null() => Ok(f.ctx.0.cast_mut().cast()),
            _ => Err(Fail::new(
                status::WRONG_PHASE,
                "this function needs the context of a running callback",
            )),
        }
    }

    /// The running callback's context for a call that says something in the guest's own name. A
    /// guest starts, stops and hears what came late in callbacks of the layer: there it is the
    /// guest's context of this thread, else all guests had one say, which stayed without them.
    pub fn own_ctx(&self) -> Result<Ctx, Fail> {
        let ctx = self.ctx()?;
        if LAYERS.get() != ctx {
            return Ok(ctx);
        }
        crate::layer().map_or(Ok(ctx), |l| {
            l.thread_ctx(self.plugin()).map_or(Ok(ctx), |own| {
                own.map_err(|s| Fail::new(s, "the server gave no context for the plugin"))
            })
        })
    }

    /// An IP address, empty for a guest that may not read them.
    pub fn address(&self, address: soulshale_abi::Str) -> soulshale_abi::Str {
        if address.len == 0 || crate::guard::addresses(self.state) {
            return address;
        }
        soulshale_abi::Str::EMPTY
    }

    /// A plugin's id: its own, or for a guest that may read the list of plugins; else empty.
    pub fn plugin_name(&self, id: soulshale_abi::Str) -> soulshale_abi::Str {
        let own = || {
            let guest = self.state.guest.upgrade();
            // SAFETY: a text of a record the server passes, valid for the call.
            guest.is_some_and(|g| unsafe { id.to_str() } == Some(&*g.id))
        };
        if id.len == 0 || own() || crate::guard::plugin_names(self.state) {
            return id;
        }
        soulshale_abi::Str::EMPTY
    }

    /// The guest's plugin id.
    pub fn plugin(&self) -> PluginId {
        self.state.child
    }

    /// A native status as a result, with the host's reason.
    pub fn status(&self, s: Status) -> Result<(), Fail> {
        if s == status::OK {
            return Ok(());
        }
        let message = crate::layer()
            .and_then(|l| crate::native::last_error(l.root))
            .unwrap_or_else(|| format!("status {s}"));
        Err(Fail::new(s, message))
    }

    /// A string result.
    pub fn call_str(&mut self, call: impl FnMut(*mut StrBuf) -> Status) -> Result<String, Fail> {
        crate::native::read_string(call)
            .map_err(|s| self.status(s).err().unwrap_or_else(|| Fail::new(s, "")))
    }

    /// A bytes result.
    pub fn call_bytes(
        &mut self,
        call: impl FnOnce(*const ByteSink) -> Status,
    ) -> Result<Vec<u8>, Fail> {
        crate::native::read_bytes(call)
            .map_err(|s| self.status(s).err().unwrap_or_else(|| Fail::new(s, "")))
    }

    /// A list result, each element converted while the host's element is valid.
    pub fn call_list<N, W>(
        &mut self,
        call: impl FnOnce(*const ListSink<N>) -> Status,
        conv: impl FnMut(&N, &mut Cx<'_>) -> Result<W, Fail>,
    ) -> Result<Vec<W>, Fail> {
        let mut list = ListState {
            cx: core::ptr::from_mut(self).cast::<Cx<'static>>(),
            conv,
            out: Vec::new(),
            failed: None,
            _n: core::marker::PhantomData::<N>,
        };
        let sink = ListSink {
            size: soulshale_abi::size_of::<ListSink<N>>(),
            state: core::ptr::from_mut(&mut list).cast(),
            push: push_fn(&list),
        };
        let s = call(&raw const sink);
        self.status(s)?;
        match list.failed {
            Some(f) => Err(f),
            None => Ok(list.out),
        }
    }

    /// In a per-owner guest's replay: the result the template's same registration had.
    pub fn replayed<R: Clone + 'static>(&mut self) -> Option<Result<R, Fail>> {
        let replay = self.state.replay.as_ref()?;
        let seq = self.state.seq;
        self.state.seq += 1;
        let r = replay
            .results
            .get(seq as usize)
            .and_then(|r| r.downcast_ref::<Result<R, Fail>>())
            .cloned();
        Some(r.unwrap_or_else(|| {
            Err(Fail::new(
                status::WRONG_PHASE,
                "a per-owner plugin registered differently than in its first instance",
            ))
        }))
    }

    /// In a per-owner guest's template: records a registration's result for the replays.
    pub fn record<R: Clone + Send + Sync + 'static>(&mut self, r: &Result<R, Fail>) {
        if self.state.template {
            self.state.seq += 1;
            if let Some(g) = self.state.guest.upgrade() {
                g.record(Box::new(r.clone()));
            }
        }
    }

    /// Settles the callbacks of a registering call: the host keeps them, or (when it refused)
    /// they are freed.
    fn settle(&mut self, ok: bool) {
        for b in self.pending.drain(..) {
            let still = PENDING.with_borrow_mut(|p| match p.iter().position(|x| *x == b) {
                Some(i) => {
                    p.swap_remove(i);
                    true
                }
                None => false,
            });
            if still && !ok {
                // SAFETY: made by `callback`; the host refused the registration and did not
                // drop it, so nobody else has it.
                drop(unsafe { Box::from_raw(b as *mut Callback) });
            }
        }
    }
}

/// The push function of a list state's types.
fn push_fn<N, W, F: FnMut(&N, &mut Cx<'_>) -> Result<W, Fail>>(
    _: &ListState<N, W, F>,
) -> unsafe extern "C" fn(*mut c_void, *const N) {
    list_push::<N, W, F>
}

struct ListState<N, W, F> {
    cx: *mut Cx<'static>,
    conv: F,
    out: Vec<W>,
    failed: Option<Fail>,
    _n: core::marker::PhantomData<N>,
}

unsafe extern "C" fn list_push<N, W, F: FnMut(&N, &mut Cx<'_>) -> Result<W, Fail>>(
    state: *mut c_void,
    item: *const N,
) {
    // SAFETY: `state` is the list state of `call_list`, alive during the call.
    let Some(list) = (unsafe { state.cast::<ListState<N, W, F>>().as_mut() }) else {
        return;
    };
    // SAFETY: the element is valid during the push; the context outlives the call.
    let (Some(item), Some(cx)) = (unsafe { item.as_ref() }, unsafe { list.cx.as_mut() }) else {
        return;
    };
    if list.failed.is_some() {
        return;
    }
    match (list.conv)(item, cx) {
        Ok(v) => list.out.push(v),
        Err(f) => list.failed = Some(f),
    }
}

unsafe extern "C" fn buffer_write(state: *mut c_void, data: Bytes) {
    // SAFETY: `state` is a buffer of the guest's state, alive during the call.
    if let Some(buffer) = unsafe { state.cast::<Vec<u8>>().as_mut() } {
        // SAFETY: the host's bytes are valid during the call.
        buffer.extend_from_slice(unsafe { slice(data.ptr, data.len) });
    }
}

/// Runs a host call of a guest: converts, calls, settles callbacks, and keeps the time spent
/// in the host off the guest's deadline.
pub fn host_call<T>(
    store: &mut StoreContextMut<'_, State>,
    f: impl FnOnce(&mut Cx<'_>) -> Result<T, Fail>,
) -> Result<T, Error> {
    call_in(store, true, f)
}

/// [`host_call`] for a part of the running callback's record: its handles are borrowed for the
/// callback, like the others of the record.
pub fn later_call<T>(
    store: &mut StoreContextMut<'_, State>,
    f: impl FnOnce(&mut Cx<'_>) -> Result<T, Fail>,
) -> Result<T, Error> {
    call_in(store, false, f)
}

fn call_in<T>(
    store: &mut StoreContextMut<'_, State>,
    owned: bool,
    f: impl FnOnce(&mut Cx<'_>) -> Result<T, Fail>,
) -> Result<T, Error> {
    let start = crate::engine::epoch();
    let r = {
        let state = store.data_mut();
        state.host_calls += 1;
        let mut cx = Cx::new(state, owned);
        cx.again = !owned;
        let r = std::panic::catch_unwind(AssertUnwindSafe(|| f(&mut cx))).unwrap_or_else(|_| {
            Err(Fail::new(
                status::PANICKED,
                "the layer panicked in a host call",
            ))
        });
        cx.settle(r.is_ok());
        r
    };
    let spent = crate::engine::epoch().saturating_sub(start);
    if spent > 0 {
        let now = crate::engine::epoch();
        let left = store.data_mut().deadline.give_back(spent, now);
        store.set_epoch_deadline(left);
    }
    r.map_err(Error::from)
}

/// Runs a guest callback from a trampoline: `user` stands for a [`Callback`], `field` the function's
/// place in it, `late` what becomes of it when the guest is busy for too long.
pub fn callback<R>(
    user: *mut c_void,
    field: usize,
    (ctx, late, order): (Ctx, Late, Order),
    f: impl FnOnce(&mut Entry<'_>, u32, u64) -> Result<R, Fail>,
) -> Result<R, Fail> {
    // SAFETY: the host passes back the user data of a registration the glue made.
    let Some(cb) = (unsafe { crate::shared::find(user) }) else {
        return Err(Fail::new(status::DISABLED, "the plugin was removed"));
    };
    std::panic::catch_unwind(AssertUnwindSafe(|| {
        cb.guest.enter(&cb, field, (ctx, late, order), f)
    }))
    .unwrap_or_else(|_| {
        Err(Fail::new(
            status::PANICKED,
            "the layer panicked in a callback",
        ))
    })
}

/// Runs a guest's handler of an event from its trampoline. When the guest is busy for too long, or
/// cannot run while the server waits for this event, one of its [`Guest::kept`] waits for it.
pub fn heard(
    user: *mut c_void,
    (ctx, event): (Ctx, *mut EventHeader),
    f: impl Fn(&mut Entry<'_>, u32, u64) -> Result<(), Fail>,
) -> Result<(), Fail> {
    let order = Order::InTicks;
    let r = callback(user, 0, (ctx, crate::guard::late(event), order), &f);
    let Err(fail) = &r else { return r };
    if !fail.refused {
        return r;
    }
    // SAFETY: the host passes back the user data of a registration the glue made.
    let Some(cb) = (unsafe { crate::shared::find(user) }) else {
        return r;
    };
    match cb.guest.keep_event(&cb, user, event, fail.late) {
        Keep::Kept => Ok(()),
        Keep::Full => callback(user, 0, (ctx, Late::Waits, order), f),
        Keep::Gone => Err(cb.guest.disabled()),
        Keep::No => r,
    }
}

/// Tells a guest how a job of its own ended, from the job's trampoline. When the guest is busy for too
/// long, or cannot run while the server waits for this call, the copy `kept` waits for it with the
/// guest's data, which the host drops after this call.
pub fn ended(
    user: *mut c_void,
    ctx: Ctx,
    kept: impl FnOnce() -> Option<crate::backlog::End>,
    f: impl Fn(&mut Entry<'_>, u32, u64) -> Result<(), Fail>,
) -> Result<(), Fail> {
    let r = callback(user, 0, (ctx, Late::Fails, Order::Keeps), &f);
    if !matches!(&r, Err(fail) if fail.refused) {
        return r;
    }
    // SAFETY: the host passes back the user data of a registration the glue made.
    let Some(cb) = (unsafe { crate::shared::find(user) }) else {
        return r;
    };
    let Some(kept) = kept() else {
        return callback(user, 0, (ctx, Late::Waits, Order::Keeps), f);
    };
    if cb.guest.keep_end(cb.heir(), kept) {
        cb.moved.store(true, Ordering::Relaxed);
        return Ok(());
    }
    Err(cb.guest.disabled())
}

/// A repeating task whose runs are at most so many ticks apart may miss one.
const OFTEN: u64 = 20;

/// Runs a guest's task from its trampoline `run`. When the guest is busy for too long, a task that
/// runs often misses this run, one that runs seldom runs as soon as the guest is free
/// ([`Guest::keep_task`]), and one that runs once runs later ([`postpone`]).
pub fn task(
    user: *mut c_void,
    ctx: Ctx,
    (run, retired): (TaskFn, TaskFn),
    f: impl Fn(&mut Entry<'_>, u32, u64) -> Result<(), Fail>,
) -> Result<(), Fail> {
    // SAFETY: the host passes back the user data of a registration the glue made.
    let Some(cb) = (unsafe { crate::shared::find(user) }) else {
        return Err(Fail::new(status::DISABLED, "the plugin was removed"));
    };
    let ticks = crate::layer().is_some_and(|l| l.owns(ctx));
    if !ticks {
        return background_task(user, &cb.guest, ctx, f);
    }
    let r = callback(user, 0, (ctx, Late::Fails, Order::Keeps), &f);
    if !matches!(&r, Err(fail) if fail.late) {
        return r;
    }
    if cb.period > OFTEN {
        return match cb.guest.keep_task(&cb, user) {
            Keep::Kept => Ok(()),
            Keep::Full => callback(user, 0, (ctx, Late::Waits, Order::Keeps), &f),
            Keep::Gone => Err(cb.guest.disabled()),
            Keep::No => r,
        };
    }
    if cb.period > 0 {
        cb.guest.tell_late("a repeating task of it missed a run");
        return Ok(());
    }
    if postpone(&cb, ctx, (run, retired)) {
        return Ok(());
    }
    callback(user, 0, (ctx, Late::Waits, Order::Keeps), f)
}

/// Runs a guest's background task, after a player who joins now ([`crate::joins`]). When its guest
/// is going to be removed, it goes with it: the guest's other tasks have to end before.
fn background_task(
    user: *mut c_void,
    guest: &Guest,
    ctx: Ctx,
    f: impl Fn(&mut Entry<'_>, u32, u64) -> Result<(), Fail>,
) -> Result<(), Fail> {
    let start = Start::now();
    let again = Cell::new(false);
    loop {
        guest.let_joins_in(&start);
        if guest.is_ending() {
            return Err(guest.disabled());
        }
        again.set(false);
        let r = callback(
            user,
            0,
            (ctx, Late::Waits, Order::Keeps),
            |e: &mut Entry<'_>, index, user| {
                // Both may have begun while it waited for the guest.
                again.set(!guest.is_ending() && guest.holds_back(&start));
                if again.get() || guest.is_ending() {
                    return Err(guest.disabled());
                }
                f(e, index, user)
            },
        );
        if !again.get() {
            return r;
        }
    }
}

/// Lets the task `cb` run once more on the owner of `ctx`, with the next tick. False when the
/// server did not take it.
fn postpone(cb: &Callback, ctx: Ctx, (run, retired): (TaskFn, TaskFn)) -> bool {
    let Some(layer) = crate::layer() else {
        return false;
    };
    let Some(owner) = layer.owner_of(ctx) else {
        return false;
    };
    let guest = Arc::clone(&cb.guest);
    let Ok(next) = Callback::new(guest, &cb.fns, cb.user, cb.drop, cb.bound) else {
        return false;
    };
    let user = Box::into_raw(Box::new(next));
    let spec = TaskSpec {
        size: soulshale_abi::size_of::<TaskSpec>(),
        owner,
        delay_ticks: 1,
        period_ticks: 0,
        run,
        drop: Some(drop_callback),
        user: user.cast(),
        // The place of `retired` among the functions.
        retired: cb.fns.get(2).is_some_and(|f| *f != 0).then_some(retired),
        flags: 0,
    };
    // The guest's data goes with the new one, which may run and end before this returns.
    cb.moved.store(true, Ordering::Relaxed);
    if layer.schedule_for(cb.guest.child(), &spec) {
        return true;
    }
    cb.moved.store(false, Ordering::Relaxed);
    // SAFETY: made above; the server refused the task and did not take it.
    drop(unsafe { Box::from_raw(user) });
    false
}

/// The status of a callback's result.
pub fn status(r: Result<(), Fail>) -> Status {
    match r {
        Ok(()) => status::OK,
        Err(f) => f.code,
    }
}

/// The status of a callback that answers something: `skipped` when the guest was not asked,
/// which must not look like an empty answer.
pub fn answered(skipped: Status, r: Result<(), Fail>) -> Status {
    match r {
        Err(f) if f.skipped => skipped,
        r => status(r),
    }
}

/// The `drop` of every registration record: frees the callback, and lets the guest free its data
/// without waiting for it ([`Guest::free_later`]).
pub unsafe extern "C" fn drop_callback(user: *mut c_void) {
    let b = user as usize;
    if b == 0 {
        return;
    }
    let pending = PENDING.with_borrow_mut(|p| match p.iter().position(|x| *x == b) {
        Some(i) => {
            p.swap_remove(i);
            true
        }
        None => false,
    });
    // SAFETY: made by `Cx::callback`; the host drops it once.
    let cb = unsafe { Box::from_raw(user.cast::<Callback>()) };
    cb.guest.backlog.forget(b);
    // A registration the host refused while the guest is still in the call: the guest frees its
    // own data when the call fails.
    if !pending && !cb.moved.load(Ordering::Relaxed) {
        cb.free();
    }
    drop(cb);
}

/// Calls the guest's handler of an event record. What the handler changed comes back
/// through `event-changes` ([`changed`]) during the call; the result is only its status.
pub fn event<W>(
    e: &mut Entry<'_>,
    index: u32,
    user: u64,
    header: *mut EventHeader,
    record: u32,
    get: impl Fn(&Exports) -> Option<TypedFunc<(u32, u64, W), (i32,)>>,
) -> Result<(), Fail>
where
    W: Convert + ComponentType + Lift + Lower + Send + Sync + 'static,
{
    // SAFETY: the host passes a record of the kind its header names.
    let size = unsafe { deref(header) }?.size as usize;
    if size < size_of::<W::Native>() {
        return Err(Fail::invalid("an event record older than this layer"));
    }
    // SAFETY: checked above: the record is at least as large as this layer's.
    let n = unsafe { deref(header.cast::<W::Native>()) }?;
    let w = {
        let mut cx = e.cx_borrowed();
        W::from_native(n, &mut cx)?
    };
    let f = get(e.exports()).ok_or_else(|| Fail::missing("an event handler export"))?;
    e.set_event(Raw(header.cast_const().cast()), record);
    let r = e.call(&f, (index, user, w));
    e.set_event(Raw(core::ptr::null()), u32::MAX);
    match r? {
        (status::OK,) => Ok(()),
        (code,) => Err(e.failed(code)),
    }
}

/// No record in a frame.
pub const NO_RECORD: (Raw, u32) = (Raw(core::ptr::null()), u32::MAX);

/// The record of the running event, valid until its callback ends, when it is the event record
/// `record` (whose native type `N` is).
pub fn event_record<N>(cx: &Cx<'_>, record: u32) -> Result<*mut N, Fail> {
    match cx.state.frames.last() {
        Some(f) if f.event.1 == record && !f.event.0.0.is_null() => {
            Ok(f.event.0.0.cast_mut().cast())
        }
        _ => Err(Fail::new(
            status::WRONG_PHASE,
            "a field or a change of an event record outside the handler of that record",
        )),
    }
}

/// The record the running callback got as the parameter `param` of the generated
/// `later-fields` (whose native type `N` is), valid until the callback ends.
pub fn param_record<N>(cx: &Cx<'_>, param: u32) -> Result<*mut N, Fail> {
    let params = cx.state.frames.last().map(|f| f.params);
    let found = params
        .iter()
        .flatten()
        .find(|(p, n)| *n == param && !p.0.is_null());
    let Some((record, _)) = found else {
        return Err(Fail::new(
            status::WRONG_PHASE,
            "a field of a callback's record outside that callback",
        ));
    };
    // SAFETY: the host's record, valid for the callback; one that grows opens with its size.
    if unsafe { *record.0.cast::<u32>() } < soulshale_abi::size_of::<N>() {
        return Err(Fail::unsupported("a field this server does not have"));
    }
    Ok(record.0.cast_mut().cast())
}

/// The record behind a pointer in the record a callback got, when it is as long as `N`: a record
/// that grows opens with its size.
///
/// # Safety
/// `p` is null or points to a record of the host, valid during the callback.
pub unsafe fn pointed<N>(p: *const N) -> Result<*const N, Fail> {
    if p.is_null() {
        return Err(Fail::invalid("a null pointer"));
    }
    // SAFETY: the caller's promise.
    if unsafe { *p.cast::<u32>() } < soulshale_abi::size_of::<N>() {
        return Err(Fail::unsupported("a field this server does not have"));
    }
    Ok(p)
}

/// Writes back a record a handler changed (`event-changes`): only into the running event,
/// and only a record of its type.
pub fn changed<W: Convert>(cx: &mut Cx<'_>, record: u32, w: &W) -> Result<(), Fail> {
    let event = event_record::<W::Native>(cx, record)?;
    // SAFETY: the record of the running event, checked by `event` to be at least as large as
    // `W::Native`; the host keeps it valid and exclusive for the callback.
    let n = unsafe { deref_mut(event) }?;
    let header = event.cast::<EventHeader>();
    // SAFETY: every record starts with its header.
    let before = unsafe { *header };
    let written = w.write_back(n, cx);
    // SAFETY: as above; the borrow of the record ended.
    crate::guard::cancel(cx.state, before, unsafe { &mut *header });
    written
}

/// The words of a block that travels in the parameters of `on-packed-inline`.
const INLINE_WORDS: usize = 13;

/// The parameters of `on-packed-inline`: the callback and the record's number, the user data,
/// the block's length and its bytes as little-endian words.
pub type InlineParams = (
    u64,
    u64,
    u32,
    u64,
    u64,
    u64,
    u64,
    u64,
    u64,
    u64,
    u64,
    u64,
    u64,
    u64,
    u64,
    u64,
);

/// The parameters of `on-packed-inline` for a block of at most `INLINE_WORDS * 8` bytes.
fn inline_params(index: u32, record: u32, user: u64, block: &[u8]) -> InlineParams {
    let mut w = [0u64; INLINE_WORDS];
    for (word, chunk) in w.iter_mut().zip(block.chunks(8)) {
        let mut b = [0u8; 8];
        b[..chunk.len()].copy_from_slice(chunk);
        *word = u64::from_le_bytes(b);
    }
    let head = u64::from(index) | (u64::from(record) << 32);
    let len = u32::try_from(block.len()).unwrap_or(u32::MAX);
    (
        head, user, len, w[0], w[1], w[2], w[3], w[4], w[5], w[6], w[7], w[8], w[9], w[10], w[11],
        w[12],
    )
}

/// Calls the guest's handler of a packed event record: the record goes as one block, in the
/// parameters when it fits (no allocation in the guest), else as a list. What the handler
/// changed comes back through `event-changes`, as on the typed path.
pub fn event_packed<W>(
    e: &mut Entry<'_>,
    index: u32,
    user: u64,
    header: *mut EventHeader,
    record: u32,
    get: impl Fn(&Exports) -> Option<wasmtime::component::Func>,
) -> Result<(), Fail>
where
    W: Packed,
{
    // SAFETY: the host passes a record of the kind its header names.
    let size = unsafe { deref(header) }?.size as usize;
    if size < size_of::<W::Native>() {
        return Err(Fail::invalid("an event record older than this layer"));
    }
    // SAFETY: checked above: the record is at least as large as this layer's.
    let n = unsafe { deref(header.cast::<W::Native>()) }?;
    let inline = e.exports().packed_inline;
    let list = get(e.exports());
    let mut buf = e.take_pack();
    let packed = {
        let mut cx = e.cx_borrowed();
        W::pack(n, &mut cx, &mut buf)
    };
    let r = packed.and_then(|()| {
        e.set_event(Raw(header.cast_const().cast()), record);
        let r = match (inline, list) {
            (Some(f), _) if buf.len() <= INLINE_WORDS * 8 => {
                e.call(&f, inline_params(index, record, user, &buf))
            }
            (_, Some(f)) => {
                // SAFETY: `packed_export` checked the export's type when it looked it up.
                let f = unsafe { TypedFunc::<(u32, u64, &[u8]), (i32,)>::new_unchecked(f) };
                e.call(&f, (index, user, buf.as_slice()))
            }
            _ => Err(Fail::missing("an event handler export")),
        };
        e.set_event(Raw(core::ptr::null()), u32::MAX);
        r
    });
    e.give_pack(buf);
    match r? {
        (status::OK,) => Ok(()),
        (code,) => Err(e.failed(code)),
    }
}

/// The export of a packed event handler, its type checked; none when it is missing or has
/// another type.
pub fn packed_export(
    store: &mut wasmtime::Store<State>,
    instance: &Instance,
    iface: Option<&ComponentExportIndex>,
    name: &str,
) -> Option<wasmtime::component::Func> {
    typed::<(u32, u64, &[u8]), (i32,)>(store, instance, iface, name).map(|f| *f.func())
}

/// A typed export of a guest, or none (logged when it exists with another type).
pub fn typed<P, R>(
    store: &mut wasmtime::Store<State>,
    instance: &Instance,
    iface: Option<&ComponentExportIndex>,
    name: &str,
) -> Option<TypedFunc<P, R>>
where
    P: ComponentNamedList + Lower,
    R: ComponentNamedList + Lift,
{
    let index = instance.get_export_index(&mut *store, iface, name)?;
    match instance.get_typed_func::<P, R>(&mut *store, &index) {
        Ok(f) => Some(f),
        Err(e) => {
            crate::native::warn(&format!(
                "{}: the export `{name}` has another type than this layer's ({e}); build the plugin again",
                store.data().id
            ));
            None
        }
    }
}

/// The layer's own functions in `soulshale:core/host`: the log, the buffered byte sinks and
/// the guest's capabilities.
pub fn link_host(inst: &mut LinkerInstance<'_, State>) -> wasmtime::Result<()> {
    inst.func_wrap(
        "log",
        |store: StoreContextMut<'_, State>, (level, message): (u32, String)| {
            store.data().log.write(level.clamp(1, 5), &message);
            Ok(())
        },
    )?;
    inst.func_wrap(
        "take-bytes",
        |mut store: StoreContextMut<'_, State>, (slot,): (u32,)| {
            let bytes = store
                .data_mut()
                .buffers
                .remove(&slot)
                .map(|b| *b)
                .unwrap_or_default();
            Ok((bytes,))
        },
    )?;
    inst.func_wrap(
        "granted",
        |store: StoreContextMut<'_, State>, (capability,): (String,)| {
            Ok((crate::guard::granted(store.data(), &capability),))
        },
    )?;
    Ok(())
}

/// A record behind a pointer.
///
/// # Safety
/// `p` is null or valid for the call.
pub unsafe fn deref<'a, T>(p: *const T) -> Result<&'a T, Fail> {
    // SAFETY: the caller's contract.
    unsafe { p.as_ref() }.ok_or_else(|| Fail::invalid("a null pointer"))
}

/// A record behind a pointer the callee writes.
///
/// # Safety
/// `p` is null or valid for the call.
pub unsafe fn deref_mut<'a, T>(p: *mut T) -> Result<&'a mut T, Fail> {
    // SAFETY: the caller's contract.
    unsafe { p.as_mut() }.ok_or_else(|| Fail::invalid("a null pointer"))
}

/// The value behind a slot of a record (`SuggestRequest::start`): one the callee may set;
/// the default for none.
///
/// # Safety
/// `p` is null or valid for the call.
pub unsafe fn slot<T: Copy + Default>(p: *mut T) -> T {
    // SAFETY: the caller's contract.
    unsafe { p.as_ref() }.copied().unwrap_or_default()
}

/// Sets the value behind a slot of a record; nothing for none.
///
/// # Safety
/// `p` is null or valid for the call.
pub unsafe fn set_slot<T>(p: *mut T, v: T) {
    // SAFETY: the caller's contract.
    if let Some(d) = unsafe { p.as_mut() } {
        *d = v;
    }
}

/// The records of a native list whose elements start with their `size` and are that many
/// bytes apart (a newer server's records are longer); none when they are shorter than `T`.
///
/// # Safety
/// `ptr` points to `len` such records (or `len` is 0).
pub unsafe fn records<'a, T: 'a>(
    ptr: *const T,
    len: usize,
) -> impl ExactSizeIterator<Item = &'a T> {
    let stride = if len == 0 || ptr.is_null() {
        0
    } else {
        // SAFETY: the caller's contract; the size comes first.
        unsafe { ptr.cast::<u32>().read() as usize }
    };
    let len = if stride >= size_of::<T>() && stride.is_multiple_of(align_of::<T>()) {
        len
    } else {
        0
    };
    // SAFETY: the caller's contract: element `i` starts `i * stride` bytes in.
    (0..len).map(move |i| unsafe { &*ptr.byte_add(i * stride) })
}

/// The elements of a native list.
///
/// # Safety
/// `ptr` points to `len` elements (or `len` is 0).
pub unsafe fn slice<'a, T>(ptr: *const T, len: usize) -> &'a [T] {
    if len == 0 || ptr.is_null() {
        &[]
    } else {
        // SAFETY: the caller's contract.
        unsafe { core::slice::from_raw_parts(ptr, len) }
    }
}

/// The elements of a native list the callee fills.
///
/// # Safety
/// `ptr` points to `len` elements (or `len` is 0).
pub unsafe fn slice_mut<'a, T>(ptr: *mut T, len: usize) -> &'a mut [T] {
    if len == 0 || ptr.is_null() {
        &mut []
    } else {
        // SAFETY: the caller's contract.
        unsafe { core::slice::from_raw_parts_mut(ptr, len) }
    }
}

/// A native string, copied (invalid UTF-8 replaced).
///
/// # Safety
/// `s` is valid for the call.
pub unsafe fn string(s: soulshale_abi::Str) -> String {
    // SAFETY: the caller's contract.
    let bytes = unsafe { slice(s.ptr, s.len) };
    // The host's strings are UTF-8: the check is the fast path, the lossy copy the fallback.
    std::str::from_utf8(bytes).map_or_else(
        |_| String::from_utf8_lossy(bytes).into_owned(),
        str::to_owned,
    )
}

/// Native bytes, copied.
///
/// # Safety
/// `b` is valid for the call.
pub unsafe fn bytes(b: Bytes) -> Vec<u8> {
    // SAFETY: the caller's contract.
    unsafe { slice(b.ptr, b.len) }.to_vec()
}

/// A zeroed buffer for a list the host fills: no larger than what the guest itself could take.
pub fn zeroed_vec<T: Copy>(cx: &Cx<'_>, len: u32) -> Result<Vec<T>, Fail> {
    let max = cx.state.limits.max_memory;
    if (len as usize).saturating_mul(size_of::<T>()) > max {
        return Err(quota::limit(format!(
            "a list of {len} elements is larger than the memory of this plugin ({} MiB); ask for \
             fewer at once",
            max >> 20
        )));
    }
    // SAFETY: only types for which all zero bits are a value are filled (checked by the
    // generator: `Ty::zero_valid`).
    Ok(vec![unsafe { core::mem::zeroed::<T>() }; len as usize])
}

/// Pushes a callback's list result into the host's sink.
///
/// # Safety
/// `sink` is the host's sink for the callback.
pub unsafe fn push_list<W, N>(
    sink: *const ListSink<N>,
    list: &[W],
    mut conv: impl FnMut(&W, &mut Cx<'_>) -> Result<N, Fail>,
    cx: &mut Cx<'_>,
) -> Result<(), Fail> {
    // SAFETY: the caller's contract.
    let sink = unsafe { deref(sink) }?;
    for v in list {
        let n = conv(v, cx)?;
        // SAFETY: the host's sink; the element lives during the push.
        unsafe { (sink.push)(sink.state, &raw const n) };
    }
    Ok(())
}
