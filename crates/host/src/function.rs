//! Functions guests offer other plugins (`soulshale.interop`). Their callers must learn whether
//! one ran: only then they know that they may call it again. So a call that did not reach the
//! guest ends with `BUSY` or `DISABLED`, and one the guest crashed in with `PANICKED`, which the
//! server passes on as `UNCLEAR`.

use core::ffi::c_void;
use std::panic::AssertUnwindSafe;

use soulshale_abi::interop::{ApiInfo, FunctionCall, call_flag, interop_status, plugin_kind};
use soulshale_abi::{ByteSink, Bytes, Ctx, ListSink, Status, status};
use soulshale_wasm_manifest::CALL;

use crate::enter::Order;
use crate::glue::ApiSpec;
use crate::guest::{Entry, Pays};
use crate::patience::Late;
use crate::rt::{self, Fail};

/// Runs a guest's function from its trampoline: `user` stands for a [`rt::Callback`], `field` the
/// function's place in it. A call that did not run writes the reason as the answer.
pub fn called(
    user: *mut c_void,
    field: usize,
    ctx: Ctx,
    (call, answer): (*const FunctionCall, *const ByteSink),
    f: impl FnOnce(&mut Entry<'_>, u32, u64) -> Result<(), Fail>,
) -> Status {
    // SAFETY: the host's record, valid for the call.
    let Ok(record) = (unsafe { rt::deref(call) }) else {
        return status::INVALID_ARGUMENT;
    };
    // SAFETY: the host passes back the user data of a registration the glue made.
    let Some(cb) = (unsafe { crate::shared::find(user) }) else {
        return status::DISABLED;
    };
    let caller = (record.caller_kind == plugin_kind::SANDBOXED)
        // SAFETY: a string of the host's record.
        .then(|| crate::layer()?.guest(&unsafe { rt::string(record.caller) }))
        .flatten();
    let pays = match caller.as_deref() {
        None => Pays::Itself,
        Some(caller) if record.flags & call_flag::LATER != 0 => Pays::Other(caller),
        Some(caller) => Pays::Around(caller),
    };
    let (mut ran, mut crashed) = (false, false);
    let ended = std::panic::catch_unwind(AssertUnwindSafe(|| {
        cb.guest.enter_for(
            pays,
            &cb,
            field,
            (ctx, Late::Function, Order::Any),
            |e, index, user| {
                ran = true;
                let ended = f(e, index, user);
                crashed = e.crashed();
                ended
            },
        )
    }));
    let why = match ended {
        _ if crashed => return status::PANICKED,
        Ok(Ok(())) => return status::OK,
        Err(_) if ran => return status::PANICKED,
        // `OK` as a failure means that nobody answered.
        Ok(Err(fail)) if ran => {
            return match fail.code {
                status::OK => status::ERROR,
                code => code,
            };
        }
        Ok(Err(fail)) => fail,
        Err(_) => Fail::new(status::DISABLED, "the layer failed before the call"),
    };
    // SAFETY: the host's sink, valid for the call.
    if let Ok(sink) = unsafe { rt::deref(answer) } {
        let text = format!("{}: {}", cb.guest.id, why.message);
        // SAFETY: as above; the text lives during the call.
        unsafe { (sink.write)(sink.state, Bytes::new(text.as_bytes())) };
    }
    if cb.guest.runs() && why.code != status::DISABLED {
        interop_status::BUSY
    } else {
        status::DISABLED
    }
}

/// The capabilities to call the plugins that offer functions now, and each of their APIs.
pub fn callable(layer: &crate::Layer) -> Vec<String> {
    unsafe extern "C" fn push(state: *mut c_void, api: *const ApiInfo) {
        // SAFETY: `state` is the list below; the host's record is valid during the push.
        if let (Some(out), Ok(api)) =
            unsafe { (state.cast::<Vec<String>>().as_mut(), rt::deref(api)) }
        {
            // SAFETY: strings of the record.
            let (plugin, name) = unsafe { (rt::string(api.plugin), rt::string(api.name)) };
            if name != plugin {
                out.push(format!("{CALL}{name}"));
            }
            out.push(format!("{CALL}{plugin}"));
        }
    }
    let mut out: Vec<String> = Vec::new();
    if let Some(interop) = layer.tables.interop {
        let sink = ListSink {
            size: soulshale_abi::size_of::<ListSink<ApiInfo>>(),
            state: (&raw mut out).cast(),
            push,
        };
        // SAFETY: the host's table; the sink and its list live during the call.
        let _ = unsafe { (interop.apis)(layer.id, &raw const sink) };
    }
    out
}

/// Refuses an API with a function that does not say who may call it. The SDKs do not build such a
/// plugin; this is for one written without them.
pub fn says_access(spec: &ApiSpec) -> Result<(), Fail> {
    use soulshale_abi::interop::function_access::{OPEN, RESTRICTED};
    let unsaid = spec
        .functions
        .iter()
        .find(|f| f.access != OPEN && f.access != RESTRICTED);
    match unsaid {
        None => Ok(()),
        Some(f) => Err(Fail::invalid(&format!(
            "the function {} of {} does not say whether it is open or restricted",
            f.name, spec.name
        ))),
    }
}
