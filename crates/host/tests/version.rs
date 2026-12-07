//! Versions: a guest that needs an interface minor the server lacks is refused with a clear
//! message, while the layer and the guests that do not need it keep running.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use common::{child, host, install, logged};

#[test]
fn a_guest_for_a_newer_server_is_refused_clearly() {
    let wasm = common::build_guests(&["soulshale-wasm-example-hello"]).remove(0);
    let dir = common::folder("version");
    install(&dir, &wasm, "hello", &[], |_| {});
    // The server has players only up to 2.1.
    host().lack = Some(("soulshale.players", 1));
    common::start();
    assert!(child("hello").is_none(), "not loaded");
    assert!(
        logged("needs soulshale.players 2.") && logged("update the server"),
        "the log says what it needs"
    );
    common::stop();
}
