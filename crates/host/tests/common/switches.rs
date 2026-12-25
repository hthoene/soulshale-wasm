//! `/soulshale plugins enable|disable` of a guest, as the server asks the layer for it.

use soulshale_abi::commands::Sender;
use soulshale_abi::{Status, Str, status};

use super::host;

pub const ENABLE: u32 = 1;
pub const DISABLE: u32 = 2;

#[repr(C)]
struct Table {
    size: u32,
    run: unsafe extern "C" fn(request: *const Request) -> Status,
}

#[repr(C)]
struct Request {
    size: u32,
    op: u32,
    name: Str,
    sender: *const Sender,
}

/// Asks the layer as the server does, for the console.
pub fn ask(op: u32, id: &str) {
    let services = host().services.clone();
    let service = services
        .iter()
        .find(|s| s.0 == "soulshale.child-manager")
        .expect("the layer offers the service");
    // SAFETY: the layer's static table of this layout.
    let table = unsafe { &*(service.1 as *const Table) };
    let request = Request {
        size: soulshale_abi::size_of::<Request>(),
        op,
        name: Str::new(id),
        sender: core::ptr::null(),
    };
    // SAFETY: the record lives for the call.
    assert_eq!(unsafe { (table.run)(&raw const request) }, status::OK);
}
