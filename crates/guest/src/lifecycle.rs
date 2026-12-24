//! The plugin's entry point and lifecycle: the adapter's root table, and the lifecycle exports
//! that call the plugin's `PluginInfo`.

use core::ffi::c_void;
use std::sync::OnceLock;

use soulshale_abi::{
    ABI_MAJOR, ABI_MINOR, ByteSink, Bytes, HostRoot, PluginId, PluginInfo, Status, Str, StrBuf,
    status,
};

use crate::bindings::exports::soulshale::guest::lifecycle::{Guest, PluginInfo as Info};
use crate::bindings::soulshale::core::types::{Error, Owner};
use crate::rt::{self, Fail};

unsafe extern "C" {
    /// The plugin's entry point (`soulshale_plugin_abi`).
    fn soulshale_plugin_abi() -> *const PluginInfo;
}

/// The plugin id the adapter passes; the layer adds the guest's real one.
const PLUGIN: PluginId = 1;

/// The adapter takes the all-zero UUID in a callback for "no player" ([`rt::player`]); an older
/// layer ignores the flag.
const NO_PLAYER: u32 = 1 << 31;

/// The root table the plugin's `load` receives.
static ROOT: HostRoot = HostRoot {
    size: soulshale_abi::size_of::<HostRoot>(),
    abi_major: ABI_MAJOR,
    abi_minor: ABI_MINOR,
    interface: root_interface,
    log: root_log,
    last_error: root_last_error,
};

unsafe extern "C" fn root_interface(
    _plugin: PluginId,
    name: Str,
    major: u16,
    min_minor: u16,
    minor_out: *mut u16,
) -> *const c_void {
    // SAFETY: the plugin passes a string valid for the call.
    let Ok(name) = (unsafe { rt::str_ref(name) }) else {
        return core::ptr::null();
    };
    let Some((table, minor)) = crate::tables::interface(name, major, min_minor) else {
        return core::ptr::null();
    };
    // SAFETY: null or the plugin's place for the minor.
    if let Some(out) = unsafe { minor_out.as_mut() } {
        *out = minor;
    }
    table
}

unsafe extern "C" fn root_log(_plugin: PluginId, level: u32, message: Str) {
    // SAFETY: the plugin passes a string valid for the call.
    let text = unsafe { rt::string(message) };
    crate::bindings::soulshale::core::host::log(level, &text);
}

unsafe extern "C" fn root_last_error(out: *mut StrBuf) -> Status {
    match rt::last_error() {
        Some(message) => match rt::write_str(out, &message) {
            Ok(()) => status::OK,
            Err(f) => f.code,
        },
        None => status::NOT_FOUND,
    }
}

/// The plugin's info record, checked once.
fn info() -> Result<&'static PluginInfo, Fail> {
    static INFO: OnceLock<usize> = OnceLock::new();
    // SAFETY: the plugin's entry point, which runs before any other of its code.
    let address = *INFO.get_or_init(|| unsafe { soulshale_plugin_abi() } as usize);
    // SAFETY: the entry point returns a pointer to a static record (or null).
    let info = unsafe { (address as *const PluginInfo).as_ref() }
        .ok_or_else(|| Fail::invalid("the plugin's entry point returned no info"))?;
    if info.abi_major != ABI_MAJOR {
        return Err(Fail::invalid(&format!(
            "the plugin is built for ABI {}, this layer has {ABI_MAJOR}",
            info.abi_major
        )));
    }
    Ok(info)
}

/// Collects the bytes a plugin writes into a sink.
unsafe extern "C" fn collect_bytes(state: *mut c_void, data: Bytes) {
    // SAFETY: `state` is the vector of `save_state`, alive during the call.
    if let Some(out) = unsafe { state.cast::<Vec<u8>>().as_mut() } {
        // SAFETY: the plugin's bytes are valid during the call.
        out.extend_from_slice(unsafe { rt::bytes_ref(data) });
    }
}

impl Guest for crate::Adapter {
    fn info() -> Option<Info> {
        let info = info().ok()?;
        Some(Info {
            abi_minor: info.abi_minor,
            flags: info.flags | NO_PLAYER,
            // SAFETY: the plugin's static string.
            sdk_version: unsafe { rt::string(info.sdk_version) },
            data_version: info.data_version,
            save_state: info.save_state.is_some(),
            restore_state: info.restore_state.is_some(),
        })
    }

    fn load(_owner: Owner) -> Result<(), Error> {
        rt::callback(false, |_| {
            let info = info()?;
            // SAFETY: the plugin's `load` with the adapter's root table.
            rt::check(unsafe { (info.load)(&raw const ROOT, PLUGIN) })
        })
    }

    fn enable() -> Result<(), Error> {
        rt::callback(true, |_| {
            let info = info()?;
            // SAFETY: the plugin's `enable` with the running callback's context.
            rt::check(unsafe { (info.enable)(rt::ctx()) })
        })
    }

    fn disable() -> Result<(), Error> {
        rt::callback(true, |_| {
            let info = info()?;
            // SAFETY: the plugin's `disable` with the running callback's context.
            rt::check(unsafe { (info.disable)(rt::ctx()) })
        })
    }

    fn save_state() -> Result<Vec<u8>, Error> {
        rt::callback(false, |_| {
            let save = info()?
                .save_state
                .ok_or_else(|| Fail::unsupported("the plugin keeps no state"))?;
            let mut out: Vec<u8> = Vec::new();
            let sink = ByteSink {
                size: soulshale_abi::size_of::<ByteSink>(),
                state: core::ptr::from_mut(&mut out).cast(),
                write: collect_bytes,
            };
            // SAFETY: the plugin's `save_state` with a sink alive during the call.
            rt::check(unsafe { save(&raw const sink) })?;
            Ok(out)
        })
    }

    fn restore_state(state: Vec<u8>) -> Result<(), Error> {
        rt::callback(false, |_| {
            let restore = info()?
                .restore_state
                .ok_or_else(|| Fail::unsupported("the plugin takes over no state"))?;
            // SAFETY: the plugin's `restore_state` with bytes alive during the call.
            rt::check(unsafe { restore(Bytes::new(&state)) })
        })
    }
}
