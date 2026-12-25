//! `soulshale-wasm-guest`: runs a native Soulshale plugin inside a WebAssembly component.
//!
//! A plugin built with the Rust SDK (`soulshale-plugin`) or against `soulshale.h` stays as it
//! is: it exports `soulshale_plugin_abi` and fetches its interface tables from the root table in
//! `load`. This crate is the host for it inside the component. Its root table hands out the
//! native C table of every interface, filled with trampolines that call the WIT imports of the
//! layer, and it exports the lifecycle and the callbacks the layer calls back. All of it is
//! generated from the plugin ABI's definition (`soulshale-wasm-gen`).
//!
//! Rust: depend on this crate, write `use soulshale_wasm_guest as _;` once, and build for
//! `wasm32-wasip2`. C/C++: link `libsoulshale_wasm_guest.a` (see `sdk/c`).
//!
//! Differences to a native host: `Ctx` and `PluginId` values are the adapter's own (the layer
//! adds the real ones); a context is valid only in its callback (`WRONG_PHASE` otherwise);
//! `lifecycle.data_dir` is `/data`; the functions guests do not get answer `UNSUPPORTED` with
//! the reason; a panic traps the guest (`panic = "abort"` is accepted).

#![allow(
    unsafe_code,
    reason = "the adapter implements the plugin ABI, which is a C ABI of raw pointers"
)]

#[doc(hidden)]
pub mod bindings {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "soulshale:guest/plugin",
        generate_all,
    });
}

mod lifecycle;
mod rt;

/// Whether the owner of the server granted the plugin a capability, such as `commands.watch`: one
/// of `optional-permissions` in its manifest may be missing. Needs no capability itself. A layer up
/// to 0.1.4 does not load a plugin that calls this.
pub fn granted(capability: &str) -> bool {
    bindings::soulshale::core::host::granted(capability)
}

/// [`granted`] for C (`sdk/c/soulshale_wasm.h`). Only in its SDK: a Rust plugin would export it, and
/// so import the function of the layer without calling it.
///
/// # Safety
/// `capability` points to `length` bytes, valid during the call.
#[cfg(feature = "c")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn soulshale_wasm_granted(capability: *const u8, length: usize) -> bool {
    // SAFETY: the caller's promise.
    let bytes = unsafe {
        rt::bytes_ref(soulshale_abi::Bytes {
            ptr: capability,
            len: length,
        })
    };
    core::str::from_utf8(bytes).is_ok_and(granted)
}

/// The generated tables, out records and callback exports.
#[allow(
    clippy::all,
    clippy::pedantic,
    unused_parens,
    missing_docs,
    reason = "generated from the ABI's definition"
)]
mod tables {
    use crate::bindings::soulshale as w;
    use crate::rt::{self, Convert, Cx, Fail};

    include!(concat!(env!("OUT_DIR"), "/guest.rs"));
}

/// The component's exports.
#[doc(hidden)]
pub struct Adapter;

bindings::export!(Adapter with_types_in bindings);
