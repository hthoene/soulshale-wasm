//! What the generated adapter code builds on: the conversion trait, failures, the frames of
//! running callbacks with their contexts, and the helpers of the native C ABI.

use core::any::Any;
use core::ffi::c_void;
use core::marker::PhantomData;
use std::cell::RefCell;

use soulshale_abi::{
    ByteSink, Bytes, Context, Ctx, EventHeader, Items, ItemsMut, ListSink, Status, Str, StrBuf,
    status,
};

use crate::bindings::soulshale::core::types::Error;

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
    /// Whether the plain fields of two native records differ.
    fn changed(a: &Self::Native, b: &Self::Native) -> bool;
}

/// A failed call: a status code and the reason.
#[derive(Debug)]
pub struct Fail {
    /// The status.
    pub code: Status,
    /// The reason.
    pub message: String,
}

impl Fail {
    /// `UNSUPPORTED` for `what`.
    pub fn unsupported(what: &str) -> Fail {
        Fail {
            code: status::UNSUPPORTED,
            message: format!("not supported for WebAssembly guests: {what}"),
        }
    }

    /// `INVALID_ARGUMENT` with the reason.
    pub fn invalid(why: &str) -> Fail {
        Fail {
            code: status::INVALID_ARGUMENT,
            message: why.to_owned(),
        }
    }

    fn code(code: Status, message: &str) -> Fail {
        Fail {
            code,
            message: message.to_owned(),
        }
    }
}

impl From<Error> for Fail {
    fn from(e: Error) -> Fail {
        Fail {
            code: e.code,
            message: e.message,
        }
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

/// What a conversion keeps alive until the call is over: nested lists, out records, and the
/// byte sinks a record passes to the host.
pub struct Cx<'a> {
    keep: Vec<Box<dyn Any>>,
    sinks: Vec<*const ByteSink>,
    _call: PhantomData<&'a ()>,
}

impl Cx<'_> {
    fn new() -> Self {
        Cx {
            keep: Vec::new(),
            sinks: Vec::new(),
            _call: PhantomData,
        }
    }

    /// Handles are the host's: the layer translates them.
    #[allow(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "the host's Cx has the same calls"
    )]
    pub fn handle_to_native(&self, _kind: usize, handle: u64) -> Result<u64, Fail> {
        Ok(handle)
    }

    /// Handles are the host's: the layer translates them.
    #[allow(clippy::unused_self, reason = "the host's Cx has the same calls")]
    pub fn handle_from_native(&self, _kind: usize, handle: u64) -> u64 {
        handle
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

    /// An out record kept until the call is over.
    pub fn keep_out<T: 'static>(&mut self, o: T) -> *const T {
        let b = Box::new(o);
        let p: *const T = &raw const *b;
        self.keep.push(b);
        p
    }

    /// The out record of a slot, made once per slot and kept for every later callback: it
    /// holds only the slot and its functions, so no callback allocates one. Slots past the
    /// kept ones (none the host hands out) are kept for the call only.
    pub fn kept_out<T: 'static>(
        &mut self,
        kept: &'static std::thread::LocalKey<RefCell<Vec<Box<T>>>>,
        slot: u32,
        make: fn(u32) -> T,
    ) -> *const T {
        const KEPT: usize = 16;
        let index = slot as usize;
        if index >= KEPT {
            return self.keep_out(make(slot));
        }
        kept.with_borrow_mut(|v| {
            while v.len() <= index {
                v.push(Box::new(make(u32::try_from(v.len()).unwrap_or(0))));
            }
            v.get(index).map_or(core::ptr::null(), |b| &raw const **b)
        })
    }

    /// A byte sink a record passes to the host: the layer buffers what it receives, and the
    /// adapter hands it over after the call. 0 for none.
    pub fn down_sink(&mut self, sink: *const ByteSink) -> u32 {
        if sink.is_null() {
            return 0;
        }
        self.sinks.push(sink);
        u32::try_from(self.sinks.len()).unwrap_or(u32::MAX)
    }

    /// Hands the buffered bytes to the byte sinks.
    fn finish(&mut self) {
        for (i, sink) in self.sinks.drain(..).enumerate() {
            let bytes = crate::bindings::soulshale::core::host::take_bytes(
                u32::try_from(i + 1).unwrap_or(0),
            );
            // SAFETY: the plugin passed the sink for the call that just ended.
            if let Some(sink) = unsafe { sink.as_ref() } {
                // SAFETY: the sink's own function and state.
                unsafe { (sink.write)(sink.state, Bytes::new(&bytes)) };
            }
        }
    }
}

thread_local! {
    static STATE: RefCell<State> = const { RefCell::new(State { frames: Vec::new(), next: 0, error: None, failed: None }) };
}

/// The running callbacks and the last error.
struct State {
    /// The context of each running callback (0: one without a context).
    frames: Vec<usize>,
    /// The last context handed out.
    next: usize,
    /// The message of the last failed call.
    error: Option<String>,
    /// The reason of the last failed callback, until the layer asks for it.
    failed: Option<String>,
}

/// Runs `f` as a callback frame (with a fresh context when `with_ctx`).
pub fn callback<T>(
    with_ctx: bool,
    f: impl FnOnce(&mut Cx<'_>) -> Result<T, Fail>,
) -> Result<T, Error> {
    STATE.with_borrow_mut(|s| {
        let ctx = if with_ctx {
            s.next = s.next.wrapping_add(1).max(1);
            s.next
        } else {
            0
        };
        s.frames.push(ctx);
    });
    let mut cx = Cx::new();
    let r = f(&mut cx);
    drop(cx);
    STATE.with_borrow_mut(|s| s.frames.pop());
    r.map_err(Error::from)
}

/// Runs `f` as a callback frame whose failure is its status code alone; the reason waits for
/// the layer's `last-error`.
pub fn callback_status<T>(
    with_ctx: bool,
    f: impl FnOnce(&mut Cx<'_>) -> Result<T, Fail>,
) -> Result<T, Status> {
    callback(with_ctx, f).map_err(|e| {
        STATE.with_borrow_mut(|s| s.failed = Some(e.message));
        e.code
    })
}

/// The reason of the last failed callback (`last-error`).
pub fn failed_reason() -> String {
    STATE
        .with_borrow_mut(|s| s.failed.take())
        .unwrap_or_default()
}

/// The player of a callback as the plugin gets it: null for the all-zero UUID, "no player".
pub fn player(player: &soulshale_abi::Uuid) -> *const soulshale_abi::Uuid {
    if player.to_u128() == 0 {
        core::ptr::null()
    } else {
        player
    }
}

/// The context of the running callback (null in one without a context).
pub fn ctx() -> Ctx {
    let top = STATE.with_borrow(|s| s.frames.last().copied().unwrap_or(0));
    top as *mut Context
}

/// Whether `ctx` is the running callback's context.
pub fn check_ctx(ctx: Ctx) -> Result<(), Fail> {
    let top = STATE.with_borrow(|s| s.frames.last().copied().unwrap_or(0));
    if top != 0 && ctx as usize == top {
        Ok(())
    } else {
        Err(Fail::code(
            status::WRONG_PHASE,
            "no context of a running callback",
        ))
    }
}

/// A context parameter of a call (`events.fire`): whether to pass the running one.
pub fn ctx_flag(ctx: Ctx) -> Result<bool, Fail> {
    if ctx.is_null() {
        return Ok(false);
    }
    check_ctx(ctx).map(|()| true)
}

/// Runs a call of the plugin into the layer: a failure becomes its status and the last error.
pub fn call(f: impl FnOnce(&mut Cx<'_>) -> Result<(), Fail>) -> Status {
    let mut cx = Cx::new();
    let r = f(&mut cx);
    if r.is_ok() {
        cx.finish();
    }
    drop(cx);
    status(r)
}

/// The status of a result; a failure becomes the last error.
pub fn status(r: Result<(), Fail>) -> Status {
    match r {
        Ok(()) => {
            STATE.with_borrow_mut(|s| s.error = None);
            status::OK
        }
        Err(f) => {
            let code = f.code;
            STATE.with_borrow_mut(|s| s.error = Some(f.message));
            code
        }
    }
}

/// `UNSUPPORTED` with the reason as the last error.
pub fn unsupported(why: &str) -> Status {
    status(Err(Fail::code(status::UNSUPPORTED, why)))
}

/// A status of a plugin callback as a result, with the plugin's last error as the reason.
pub fn check(s: Status) -> Result<(), Fail> {
    if s == status::OK {
        return Ok(());
    }
    let message = STATE
        .with_borrow(|st| st.error.clone())
        .unwrap_or_else(|| format!("status {s}"));
    Err(Fail { code: s, message })
}

/// The plugin's function at table index `index`.
///
/// # Safety
/// `F` is the function pointer type the plugin registered the index with.
pub unsafe fn function<F: Copy>(index: u32) -> Result<F, Fail> {
    if index == 0 || size_of::<F>() != size_of::<usize>() {
        return Err(Fail::invalid("no function"));
    }
    let address = index as usize;
    // SAFETY: a function pointer is an index of the function table on wasm32, and the layer
    // passes back the index the plugin registered for this type.
    Ok(unsafe { core::mem::transmute_copy::<usize, F>(&address) })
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

/// The records of a native list whose elements start with their `size` and are that many
/// bytes apart (a newer server's records are longer); none when they are shorter than `T`.
///
/// # Safety
/// `ptr` points to `len` such records (or `len` is 0).
pub unsafe fn records<'a, T: 'a>(ptr: *const T, len: usize) -> impl Iterator<Item = &'a T> {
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

/// A native string, borrowed.
///
/// # Safety
/// `s` is valid for the call.
pub unsafe fn str_ref<'a>(s: Str) -> Result<&'a str, Fail> {
    // SAFETY: the caller's contract.
    core::str::from_utf8(unsafe { slice(s.ptr, s.len) })
        .map_err(|_| Fail::invalid("a string that is not UTF-8"))
}

/// Native bytes, borrowed.
///
/// # Safety
/// `b` is valid for the call.
pub unsafe fn bytes_ref<'a>(b: Bytes) -> &'a [u8] {
    // SAFETY: the caller's contract.
    unsafe { slice(b.ptr, b.len) }
}

/// A native string, copied (invalid UTF-8 replaced).
///
/// # Safety
/// `s` is valid for the call.
pub unsafe fn string(s: Str) -> String {
    // SAFETY: the caller's contract.
    String::from_utf8_lossy(unsafe { slice(s.ptr, s.len) }).into_owned()
}

/// Native bytes, copied.
///
/// # Safety
/// `b` is valid for the call.
pub unsafe fn bytes(b: Bytes) -> Vec<u8> {
    // SAFETY: the caller's contract.
    unsafe { slice(b.ptr, b.len) }.to_vec()
}

/// The length of a list the callee fills, as its capacity in WIT.
pub fn capacity(len: usize) -> Result<u32, Fail> {
    u32::try_from(len).map_err(|_| Fail::code(status::LIMIT, "a list too long"))
}

/// Writes a string result (`BUFFER_TOO_SMALL` with the needed length when it does not fit).
pub fn write_str(out: *mut StrBuf, s: &str) -> Result<(), Fail> {
    // SAFETY: `out` is the caller's buffer for the call.
    let buf = unsafe { deref_mut(out) }?;
    buf.len = s.len();
    if s.len() > buf.cap {
        return Err(Fail::code(
            status::BUFFER_TOO_SMALL,
            "the buffer is too small",
        ));
    }
    if !s.is_empty() {
        // SAFETY: `buf.ptr` has room for `cap` bytes.
        unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), buf.ptr, s.len()) };
    }
    Ok(())
}

/// Writes a bytes result.
///
/// # Safety
/// `out` is the caller's sink for the call.
pub unsafe fn write_bytes(out: *const ByteSink, b: &[u8]) -> Result<(), Fail> {
    // SAFETY: the caller's contract.
    let sink = unsafe { deref(out) }?;
    // SAFETY: the sink's own function and state.
    unsafe { (sink.write)(sink.state, Bytes::new(b)) };
    Ok(())
}

/// Pushes the elements of a list result into the caller's sink.
///
/// # Safety
/// `out` is the caller's sink for the call.
pub unsafe fn push_each<W, N>(
    out: *const ListSink<N>,
    list: &[W],
    mut conv: impl FnMut(&W, &mut Cx<'_>) -> Result<N, Fail>,
    cx: &mut Cx<'_>,
) -> Result<(), Fail> {
    // SAFETY: the caller's contract.
    let sink = unsafe { deref(out) }?;
    for v in list {
        let n = conv(v, cx)?;
        // SAFETY: the sink's own function and state; `n` lives during the push.
        unsafe { (sink.push)(sink.state, &raw const n) };
    }
    Ok(())
}

/// Collects a list a plugin callback pushes into a native sink.
pub struct Collect<N, W, F> {
    out: Vec<W>,
    conv: F,
    failed: Option<Fail>,
    sink: ListSink<N>,
}

impl<N, W, F: FnMut(&N, &mut Cx<'_>) -> Result<W, Fail>> Collect<N, W, F> {
    /// A collector converting each element with `conv`.
    pub fn new(conv: F) -> Self {
        Collect {
            out: Vec::new(),
            conv,
            failed: None,
            sink: ListSink {
                size: soulshale_abi::size_of::<ListSink<N>>(),
                state: core::ptr::null_mut(),
                push: collect_push::<N, W, F>,
            },
        }
    }

    /// The sink to pass (valid while `self` does not move).
    pub fn sink(&mut self) -> *const ListSink<N> {
        self.sink.state = core::ptr::from_mut(self).cast();
        &raw const self.sink
    }

    /// The collected list.
    pub fn finish(self) -> Result<Vec<W>, Fail> {
        match self.failed {
            Some(f) => Err(f),
            None => Ok(self.out),
        }
    }
}

unsafe extern "C" fn collect_push<N, W, F: FnMut(&N, &mut Cx<'_>) -> Result<W, Fail>>(
    state: *mut c_void,
    item: *const N,
) {
    // SAFETY: `state` is the collector that made the sink, alive during the callback.
    let Some(c) = (unsafe { state.cast::<Collect<N, W, F>>().as_mut() }) else {
        return;
    };
    // SAFETY: the element is valid during the push.
    let Some(item) = (unsafe { item.as_ref() }) else {
        return;
    };
    let mut cx = Cx::new();
    match (c.conv)(item, &mut cx) {
        Ok(v) => c.out.push(v),
        Err(f) => c.failed = Some(f),
    }
}

/// The fields the server added to an event record after its release (the layer's generator,
/// `later`): each comes from an import of its own, in a handler of that record.
pub trait Later: Convert {
    /// Fills them into the native record.
    fn fill(_n: &mut Self::Native, _cx: &mut Cx<'_>) -> Result<(), Fail> {
        Ok(())
    }
    /// Passes on what the handler changed in them.
    fn give(_before: &Self::Native, _n: &Self::Native, _cx: &mut Cx<'_>) -> Result<(), Fail> {
        Ok(())
    }
}

/// Calls the plugin's handler of an event record and answers its status; a changed record
/// goes to the layer through `changed` first.
pub fn event<W: Later>(
    callback_index: u32,
    user: u64,
    event: W,
    changed: impl FnOnce(&W),
) -> Status {
    deliver::<W>(callback_index, user, |cx| event.to_native(cx), changed)
}

/// [`event`] for a record of the packed path: the native record is unpacked from the block,
/// its strings and bytes point into it.
pub fn event_packed<W: Packed + Later>(
    callback_index: u32,
    user: u64,
    block: &[u8],
    changed: impl FnOnce(&W),
) -> Status {
    deliver::<W>(
        callback_index,
        user,
        |cx| W::unpack(&mut Reader { block, at: 0 }, cx),
        changed,
    )
}

fn deliver<W: Later>(
    callback_index: u32,
    user: u64,
    native: impl FnOnce(&mut Cx<'_>) -> Result<W::Native, Fail>,
    changed: impl FnOnce(&W),
) -> Status {
    let r = callback_status(true, |cx| {
        // SAFETY: the layer passes back the index the plugin subscribed with an `EventFn`.
        let f: soulshale_abi::events::EventFn = unsafe { function(callback_index) }?;
        let mut n = native(cx)?;
        let header = core::ptr::from_mut(&mut n).cast::<EventHeader>();
        // SAFETY: every event record opens with its header.
        unsafe { (*header).size = soulshale_abi::size_of::<W::Native>() };
        W::fill(&mut n, cx)?;
        let before = n;
        // SAFETY: the plugin's handler with its own user data and a record of its kind.
        let r = check(unsafe { f(user as usize as *mut c_void, ctx(), header) });
        // What it changed counts also when it failed after that, as for a native plugin.
        if W::changed(&before, &n) {
            changed(&W::from_native(&n, cx)?);
        }
        W::give(&before, &n, cx)?;
        r
    });
    match r {
        Ok(()) => status::OK,
        Err(code) => code,
    }
}

/// `on-packed-inline`: the block from the parameter words (on the stack of this call, so an
/// event delivered while another one runs has its own), delivered by its record's number.
pub fn inline(
    head: u64,
    user: u64,
    len: u32,
    words: [u64; 13],
    deliver: impl FnOnce(u32, u32, u64, &[u8]) -> Status,
) -> Status {
    let mut bytes = [0u8; 13 * 8];
    for (chunk, w) in bytes.as_chunks_mut::<8>().0.iter_mut().zip(words) {
        *chunk = w.to_le_bytes();
    }
    let Some(block) = bytes.get(..len as usize) else {
        return refused(
            status::INVALID_ARGUMENT,
            "a packed event block longer than its words",
        );
    };
    #[allow(clippy::cast_possible_truncation, reason = "the halves of the head")]
    deliver((head >> 32) as u32, head as u32, user, block)
}

/// A callback that fails before it runs: the status, with the reason for `last-error`.
pub fn refused(code: Status, why: &str) -> Status {
    STATE.with_borrow_mut(|s| s.failed = Some(why.to_owned()));
    code
}

/// A record of the packed event path (see the layer's generator, `packed`).
pub trait Packed: Convert {
    /// The native record of a block; its strings and bytes point into the block.
    fn unpack(r: &mut Reader<'_>, cx: &mut Cx<'_>) -> Result<Self::Native, Fail>;
}

/// Reads a packed block.
pub struct Reader<'a> {
    block: &'a [u8],
    at: usize,
}

/// A scalar of the packed encoding.
pub trait Get: Sized {
    /// Reads it from little-endian bytes of its size.
    fn get(bytes: &[u8]) -> Self;
    /// Its size.
    const SIZE: usize;
}

macro_rules! get_le {
    ($($t:ty),*) => {$(
        impl Get for $t {
            const SIZE: usize = size_of::<$t>();
            fn get(bytes: &[u8]) -> Self {
                let mut a = [0; size_of::<$t>()];
                a.copy_from_slice(bytes);
                <$t>::from_le_bytes(a)
            }
        }
    )*};
}
get_le!(u8, u16, u32, u64, i8, i16, i32, i64, f32, f64);

impl Get for bool {
    const SIZE: usize = 1;
    fn get(bytes: &[u8]) -> Self {
        bytes[0] != 0
    }
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Fail> {
        let end = self.at.checked_add(n).filter(|e| *e <= self.block.len());
        let Some(end) = end else {
            return Err(Fail::invalid("a packed event record cut short"));
        };
        let bytes = &self.block[self.at..end];
        self.at = end;
        Ok(bytes)
    }

    /// A scalar.
    pub fn get<T: Get>(&mut self) -> Result<T, Fail> {
        self.take(T::SIZE).map(T::get)
    }

    /// A length or count; never more than the bytes left.
    pub fn len(&mut self) -> Result<usize, Fail> {
        let n = self.get::<u32>()? as usize;
        if n > self.block.len() - self.at {
            return Err(Fail::invalid("a packed event record cut short"));
        }
        Ok(n)
    }

    /// A string in the block.
    pub fn str(&mut self) -> Result<Str, Fail> {
        let n = self.len()?;
        let bytes = self.take(n)?;
        Ok(Str {
            ptr: bytes.as_ptr(),
            len: bytes.len(),
        })
    }

    /// Bytes in the block.
    pub fn bytes(&mut self) -> Result<Bytes, Fail> {
        let n = self.len()?;
        let bytes = self.take(n)?;
        Ok(Bytes {
            ptr: bytes.as_ptr(),
            len: bytes.len(),
        })
    }
}

/// The message of the last failed call.
pub fn last_error() -> Option<String> {
    STATE.with_borrow(|s| s.error.clone())
}
