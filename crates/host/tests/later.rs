//! Fields the server added to a record after its release (the generator's `later`): a plugin
//! reads and changes them as a native one does, and only while it handles that record.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use common::{global, install, login, results};
use soulshale_abi::events::event;
use soulshale_abi::status;

#[test]
fn a_plugin_reads_and_changes_fields_added_later() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("later");
    std::fs::create_dir_all(dir.join("later")).unwrap();
    std::fs::write(dir.join("later/mode"), "later").unwrap();
    install(&dir, &wasm, "later", &[], |_| {});
    common::start();
    login(event::PLAYER_LOGIN, false);
    common::join(global());
    common::connection_close(false);
    common::connection_close(true);
    let death = common::player_death();
    let dropped = common::block_drop();
    let grown = common::growth_blocks();
    let key = common::density_key();
    let got = results(&dir, "later");
    common::stop();

    let refused = format!("Err({})", status::WRONG_PHASE);
    assert_eq!(
        got,
        [
            "load later".to_owned(),
            format!("load {refused}"),
            "world 42 9".to_owned(),
            "client 770 Some(\"sent.example.org\")".to_owned(),
            "enable later".to_owned(),
            "login sent.example.org:25565 Ok(\"sent.example.org:25565\")".to_owned(),
            // In a handler of another record: never the login before.
            format!("join {refused}"),
            // It reads whether the player joined, so it hears of a login that broke off too.
            "close false".to_owned(),
            "close true".to_owned(),
            "death 3 true".to_owned(),
            "drop 2".to_owned(),
            "growth 3 \"minecraft:oak\"".to_owned(),
            "density 9 0".to_owned(),
        ]
    );
    assert_eq!(death, (4, 0.5, Some("gone".to_owned())));
    assert_eq!(dropped, [1, 0]);
    // Both lists a handler may change come back.
    assert_eq!(grown, ([7, 2, 3], [1, 1, 0]));
    assert_eq!(key, 5);
}
