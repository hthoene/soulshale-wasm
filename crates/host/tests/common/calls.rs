//! The fake host's side of the functions plugins offer each other: it keeps what is offered and
//! calls it.

use core::ffi::c_void;

use soulshale_abi::interop::{
    ApiSpec, FunctionCall, FunctionFn, Interop, function_access, plugin_kind,
};
use soulshale_abi::{ByteSink, Bytes, Ctx, PluginId, Status, Str, status};

use super::{fake, global, host, text};

/// The functions a plugin offers.
pub struct Offered {
    pub name: String,
    /// Each function's name and access.
    pub functions: Vec<(String, u32)>,
    run: FunctionFn,
    user: usize,
}

unsafe extern "C" fn offer(_plugin: PluginId, spec: *const ApiSpec, out: *mut u64) -> Status {
    // SAFETY: the layer's record, and the functions it names.
    let (spec, functions) = unsafe {
        let spec = &*spec;
        let f = spec.functions;
        (spec, core::slice::from_raw_parts(f.ptr, f.len))
    };
    let mut h = host();
    h.offered.push(Offered {
        name: text(spec.name),
        functions: functions.iter().map(|f| (text(f.name), f.access)).collect(),
        run: spec.run,
        user: spec.user as usize,
    });
    // SAFETY: the layer's place.
    unsafe { *out = h.offered.len() as u64 };
    status::OK
}

pub static INTEROP: Interop = Interop {
    offer,
    ..fake::f_interop::TABLE
};

/// Calls an offered function with CBOR as the plugin `tester`; what it answers.
pub fn call(api: &str, function: &str, data: &[u8]) -> (Status, Vec<u8>) {
    call_in(global(), api, function, data)
}

/// [`call`] with the context `ctx`; null as from a thread of the plugin's own.
pub fn call_in(ctx: Ctx, api: &str, function: &str, data: &[u8]) -> (Status, Vec<u8>) {
    unsafe extern "C" fn write(state: *mut c_void, data: Bytes) {
        // SAFETY: the vector below, and the bytes of the answer.
        unsafe {
            (*state.cast::<Vec<u8>>())
                .extend_from_slice(core::slice::from_raw_parts(data.ptr, data.len));
        }
    }
    let (run, user, index) = {
        let h = host();
        let offered = h.offered.iter().rev().find(|o| o.name == api).expect(api);
        let index = offered.functions.iter().position(|(n, _)| n == function);
        (offered.run, offered.user, index.expect(function))
    };
    let call = FunctionCall {
        size: soulshale_abi::size_of::<FunctionCall>(),
        flags: 0,
        function: u32::try_from(index).unwrap(),
        caller_kind: plugin_kind::NATIVE,
        call: 0,
        caller: Str::new("tester"),
        data: Bytes::new(data),
    };
    let mut answer = Vec::new();
    let sink = ByteSink {
        size: soulshale_abi::size_of::<ByteSink>(),
        state: (&raw mut answer).cast(),
        write,
    };
    // SAFETY: the function and its data as it was offered, records valid for the call.
    let status = unsafe { run(user as *mut c_void, ctx, &raw const call, &raw const sink) };
    (status, answer)
}

/// Fields that are texts, as CBOR.
fn fields(of: &[(&str, &str)]) -> Vec<u8> {
    let mut out = vec![0xa0 | u8::try_from(of.len()).unwrap()];
    for text in of.iter().flat_map(|(name, value)| [name, value]) {
        out.extend([0x78, u8::try_from(text.len()).unwrap()]);
        out.extend(text.as_bytes());
    }
    out
}

/// Checks the two functions every example offers: one tells the greeting, one changes it.
pub fn example_offers(id: &str, greeting: &str) {
    let functions = host()
        .offered
        .iter()
        .find(|o| o.name == id)
        .map(|o| o.functions.clone());
    assert_eq!(
        functions.expect(id),
        [
            ("greeting".to_owned(), function_access::OPEN),
            ("set_greeting".to_owned(), function_access::RESTRICTED)
        ]
    );
    let ask = || {
        let (status, answer) = call(id, "greeting", &fields(&[("name", "Alex")]));
        assert_eq!(status, status::OK);
        String::from_utf8_lossy(&answer).into_owned()
    };
    assert!(ask().contains(greeting), "{}", ask());
    let (status, answer) = call(id, "set_greeting", &fields(&[("text", "Welcome!")]));
    assert_eq!((status, answer), (status::OK, vec![0xa0]));
    assert!(ask().ends_with("Welcome!"));
    // It ran: what the caller learns must not say that nothing happened.
    let (status, why) = call(id, "set_greeting", &fields(&[]));
    assert_eq!(status, status::ERROR);
    assert!(
        String::from_utf8_lossy(&why).contains("text"),
        "it says why"
    );
    assert_eq!(call(id, "greeting", &[1]).0, status::INVALID_ARGUMENT);
}
