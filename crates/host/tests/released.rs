//! A plugin built with the SDK of an earlier release loads and gets its events as before
//! (`tests/guests/released`): the shapes and event numbers it was built against stay.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use common::{chat, child, global, logged, login, results, server_command, sign_change};
use soulshale_abi::events::event;
use soulshale_abi::hosting::child_state;

#[test]
fn a_plugin_built_with_a_released_sdk_runs() {
    let dir = common::folder("released");
    std::fs::write(
        dir.join("permissions.toml"),
        "[grants]\nreleased = [\"commands.watch\"]\n",
    )
    .unwrap();
    std::fs::copy(
        common::repo().join("tests/guests/released/built-with-0.1.1.wasm"),
        dir.join("released.wasm"),
    )
    .unwrap();
    common::start();
    let loaded = child("released");
    let c = loaded.unwrap_or_else(|| panic!("the plugin loads: {:?}", common::host().log));
    assert_eq!(c.state, child_state::ENABLED);
    assert!(!logged("has another type"), "every export it has fits");

    common::join(global());
    let (_, message, _) = login(event::PLAYER_LOGIN, false);
    chat(global(), "hi");
    assert!(server_command("say x"), "its handler cancels");
    let lines = sign_change();
    let got = results(&dir, "released");
    common::stop();
    assert_eq!(
        got,
        [
            "load",
            "join Alex",
            "login Alex localhost:25565",
            "chat Alex hi",
            "console say x",
            "sign BlockPos { x: 0, y: 64, z: 0 }",
        ]
    );
    assert_eq!(message.as_deref(), Some("later"));
    assert_eq!(lines.as_deref(), Some("[\"a\",\"\",\"\",\"\"]"));
}
