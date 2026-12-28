//! The native host as the layer sees it: the root table, logging, the last error, and reading
//! strings, bytes and lists through the C ABI.

use core::ffi::c_void;

use soulshale_abi::{
    ByteSink, Bytes, HostRoot, ListSink, PluginId, Status, Str, StrBuf, log_level, status,
};

/// Logs under the plugin `plugin` (the layer or a guest's child id).
pub fn log(root: &HostRoot, plugin: PluginId, level: u32, message: &str) {
    // SAFETY: the host's root table; the string lives during the call.
    unsafe { (root.log)(plugin, level, Str::new(message)) };
}

/// The longest message of the layer itself.
const MAX_OWN: usize = 16 << 10;

/// A message of the layer, which may hold text of a guest (why it failed, its manifest).
fn own(message: &str) -> String {
    crate::clean::text(message, MAX_OWN)
}

/// Logs a warning under the layer.
pub fn warn(message: &str) {
    if let Some(l) = crate::layer() {
        log(l.root, l.id, log_level::WARN, &own(message));
    }
}

/// Logs information under the layer.
pub fn info(message: &str) {
    if let Some(l) = crate::layer() {
        log(l.root, l.id, log_level::INFO, &own(message));
    }
}

/// Logs an error under the layer.
pub fn error(message: &str) {
    if let Some(l) = crate::layer() {
        log(l.root, l.id, log_level::ERROR, &own(message));
    }
}

/// The message of this thread's last failed host call.
pub fn last_error(root: &HostRoot) -> Option<String> {
    // SAFETY: the host's root table; the buffer lives during the call.
    read_string(|buf| unsafe { (root.last_error)(buf) })
        .ok()
        .filter(|m| !m.is_empty())
}

/// Reads a string through a function that fills a [`StrBuf`], growing the buffer until it
/// fits.
pub fn read_string(mut call: impl FnMut(*mut StrBuf) -> Status) -> Result<String, Status> {
    let mut buf = vec![0u8; 256];
    loop {
        let mut out = StrBuf {
            ptr: buf.as_mut_ptr(),
            cap: buf.len(),
            len: 0,
        };
        let code = call(&raw mut out);
        if code == status::BUFFER_TOO_SMALL || (code == status::OK && out.len > buf.len()) {
            buf.resize(out.len.max(buf.len() * 2), 0);
            continue;
        }
        if code != status::OK {
            return Err(code);
        }
        buf.truncate(out.len);
        return Ok(String::from_utf8_lossy(&buf).into_owned());
    }
}

unsafe extern "C" fn collect(state: *mut c_void, data: Bytes) {
    // SAFETY: `state` is the vector of `read_bytes`, alive during the call.
    if let Some(out) = unsafe { state.cast::<Vec<u8>>().as_mut() }
        && !data.ptr.is_null()
    {
        // SAFETY: the host's bytes are valid during the call.
        out.extend_from_slice(unsafe { core::slice::from_raw_parts(data.ptr, data.len) });
    }
}

/// Reads bytes through a function that writes them into a [`ByteSink`].
pub fn read_bytes(call: impl FnOnce(*const ByteSink) -> Status) -> Result<Vec<u8>, Status> {
    let mut out: Vec<u8> = Vec::new();
    let sink = ByteSink {
        size: soulshale_abi::size_of::<ByteSink>(),
        state: core::ptr::from_mut(&mut out).cast(),
        write: collect,
    };
    let code = call(&raw const sink);
    if code == status::OK {
        Ok(out)
    } else {
        Err(code)
    }
}

unsafe extern "C" fn visit<N, F: FnMut(&N)>(state: *mut c_void, item: *const N) {
    // SAFETY: `state` is the closure of `read_list`, alive during the call; so is the element.
    if let (Some(f), Some(item)) = (unsafe { state.cast::<F>().as_mut() }, unsafe {
        item.as_ref()
    }) {
        f(item);
    }
}

/// Calls `f` with every element of a function that writes them into a [`ListSink`].
pub fn read_list<N, F: FnMut(&N)>(
    call: impl FnOnce(*const ListSink<N>) -> Status,
    mut f: F,
) -> Result<(), Status> {
    let sink = ListSink {
        size: soulshale_abi::size_of::<ListSink<N>>(),
        state: core::ptr::from_mut(&mut f).cast(),
        push: visit::<N, F>,
    };
    match call(&raw const sink) {
        status::OK => Ok(()),
        s => Err(s),
    }
}

/// The table of an interface, or none when the host lacks it.
///
/// # Safety
/// `root` is the host's root table.
pub unsafe fn interface<T>(
    root: &HostRoot,
    plugin: PluginId,
    name: &str,
    minor: u16,
) -> Option<&'static T> {
    // SAFETY: the host's root table; it returns its own static table of `name` or null.
    let table = unsafe {
        (root.interface)(
            plugin,
            Str::new(name),
            soulshale_abi::ABI_MAJOR,
            minor,
            core::ptr::null_mut(),
        )
    };
    // SAFETY: a table the host keeps for the process's lifetime.
    unsafe { table.cast::<T>().as_ref() }
}
