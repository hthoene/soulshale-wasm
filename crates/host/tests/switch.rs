//! `/soulshale plugins disable|enable` for a guest, as the server asks the layer for it: a guest
//! that is off is stopped and removed, stays off after a reload and at the next start, and
//! starts again from its file; `/wasm enable` of it goes through the server.

#![allow(
    unsafe_code,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it, and it asks through a C ABI"
)]

mod common;

use common::{child, global, host, install, logged, run_until, wasm_command};
use soulshale_abi::commands::Sender;
use soulshale_abi::hosting::child_state;
use soulshale_abi::{Status, Str, status};

const ENABLE: u32 = 1;
const DISABLE: u32 = 2;
/// The numbers of `/wasm enable` and `/wasm disable`.
const WASM_ENABLE: u32 = 5;
const WASM_DISABLE: u32 = 6;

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
fn ask(op: u32, id: &str) {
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

fn runs(id: &str) -> bool {
    child(id).is_some_and(|c| !c.removed && c.state == child_state::ENABLED)
}

/// How many guests handle a chat message.
fn listeners() -> usize {
    common::chat(global(), "hi").len()
}

#[test]
fn a_guest_is_turned_off_and_on_by_the_server() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("switch");
    for id in ["first", "second", "third"] {
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(id).join("mode"), "event").unwrap();
        install(&dir, &wasm, id, &[], |_| {});
    }
    host().off.push("third".to_owned());
    common::start();
    assert!(runs("first") && runs("second") && child("third").is_none());
    assert!(!logged("third"), "the server names the ones that are off");
    assert_eq!(listeners(), 2);

    // Off: gone at once, nothing of it stays, and a reload does not bring it back.
    host().off.push("first".to_owned());
    ask(DISABLE, "first");
    run_until(|| logged("first is disabled. It stays off"));
    let first = child("first").unwrap();
    assert!(first.removed);
    assert!(host().subs.iter().all(|s| s.plugin != first.id));
    assert!(host().tasks.iter().all(|t| t.plugin != first.id));
    assert_eq!(listeners(), 1);
    ask(ENABLE, "first");
    run_until(|| logged("first did not load: it is turned off"));
    assert!(!runs("first"));

    // `/wasm enable` asks the server, and the answer goes to the player who asked.
    let args = [("plugin", "first")];
    assert_eq!(wasm_command(WASM_ENABLE, &args), 1);
    assert_eq!(host().console, ["soulshale plugins enable wasm:first"]);
    host().off.retain(|id| id != "first");
    host().messages.clear();
    ask(ENABLE, "first");
    run_until(|| runs("first"));
    assert!(host().messages.iter().any(|m| m.contains("is enabled")));
    assert_eq!(listeners(), 2);

    // A pause holds until the next start, and the server ends it too.
    assert_eq!(wasm_command(WASM_DISABLE, &args), 1);
    let said = host().messages.last().cloned().unwrap();
    assert!(said.contains("until the next start"), "{said}");
    assert_eq!(listeners(), 1);
    ask(ENABLE, "first");
    run_until(|| runs("first"));
    assert_eq!(listeners(), 2);
    common::stop();
}
