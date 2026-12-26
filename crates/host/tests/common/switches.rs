//! `/soulshale plugins enable|disable` of a guest, as the server asks the layer for it.

use std::ffi::c_void;
use std::sync::Mutex;

use soulshale_abi::commands::Sender;
use soulshale_abi::{Status, Str, status};

use super::host;

pub const ENABLE: u32 = 1;
pub const DISABLE: u32 = 2;

#[repr(C)]
struct Table {
    size: u32,
    run: unsafe extern "C" fn(request: *const Request) -> Status,
    plugins: unsafe extern "C" fn(
        state: *mut c_void,
        push: unsafe extern "C" fn(state: *mut c_void, plugin: *const Told),
    ),
}

#[repr(C)]
struct Told {
    size: u32,
    state: u32,
    id: Str,
    name: Str,
    version: Str,
    group: Str,
    reason: Str,
    file: Str,
}

#[repr(C)]
struct End {
    size: u32,
    result: u32,
    text: Str,
}

/// How the requests ended: the ticket, `manager_end` and the text.
static ENDS: Mutex<Vec<(u64, u32, String)>> = Mutex::new(Vec::new());

unsafe extern "C" fn done(ticket: u64, end: *const End) {
    // SAFETY: the layer's record, valid for the call.
    let (result, text) = unsafe { ((*end).result, (*end).text.to_str().expect("UTF-8")) };
    ENDS.lock()
        .expect("the ends")
        .push((ticket, result, text.to_owned()));
}

/// Takes the ends told so far.
pub fn ends() -> Vec<(u64, u32, String)> {
    std::mem::take(&mut ENDS.lock().expect("the ends"))
}

unsafe extern "C" fn push(state: *mut c_void, plugin: *const Told) {
    // SAFETY: the list of `told`, and the layer's record, valid for the call.
    unsafe {
        let (list, plugin) = (&mut *state.cast::<Vec<_>>(), &*plugin);
        let text = |s: Str| s.to_str().expect("UTF-8").to_owned();
        list.push((
            text(plugin.id),
            plugin.state,
            text(plugin.reason),
            text(plugin.file),
        ));
    }
}

/// The layer's plugins: id, `plugin_state`, reason and file.
pub fn told() -> Vec<(String, u32, String, String)> {
    let mut list = Vec::new();
    // SAFETY: the layer's function with the list `push` takes.
    unsafe { (table().plugins)((&raw mut list).cast(), push) };
    list
}

#[repr(C)]
struct Request {
    size: u32,
    op: u32,
    name: Str,
    sender: *const Sender,
    ticket: u64,
    done: unsafe extern "C" fn(ticket: u64, end: *const End),
}

fn table() -> &'static Table {
    let services = host().services.clone();
    let service = services
        .iter()
        .find(|s| s.0 == "soulshale.child-manager")
        .expect("the layer offers the service");
    // SAFETY: the layer's static table of this layout.
    unsafe { &*(service.1 as *const Table) }
}

/// Asks the layer as the server does, for the console.
pub fn ask(op: u32, id: &str) {
    ask_with(op, id, 0, size_of::<Request>());
}

/// [`ask`] as a server before version 2 of the service does.
pub fn ask_old(op: u32, id: &str) {
    ask_with(op, id, 0, std::mem::offset_of!(Request, ticket));
}

/// [`ask`] with the ticket the end comes with.
pub fn ask_ticket(op: u32, id: &str, ticket: u64) {
    ask_with(op, id, ticket, size_of::<Request>());
}

fn ask_with(op: u32, id: &str, ticket: u64, size: usize) {
    let request = Request {
        size: u32::try_from(size).expect("a small record"),
        op,
        name: Str::new(id),
        sender: core::ptr::null(),
        ticket,
        done,
    };
    // SAFETY: the record lives for the call.
    assert_eq!(unsafe { (table().run)(&raw const request) }, status::OK);
}
