//! The operators, the whitelist and the bans: what a plugin reads and changes, and who it hears
//! changed them, with the owner's approval and without.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use common::lists::{change_lists, command_message};
use common::{host, install, results};
use soulshale_abi::status;

#[test]
fn a_plugin_reads_the_lists_and_hears_who_changed_them() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("lists");
    let needs = ["commands.watch", "server.access", "server.lists"];
    std::fs::write(
        dir.join("permissions.toml"),
        format!("[grants]\napproved = {needs:?}\n"),
    )
    .unwrap();
    for id in ["approved", "asking"] {
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(id).join("mode"), "lists").unwrap();
        install(&dir, &wasm, id, &[], |m| {
            m.optional_permissions = needs.map(|c| (c.to_owned(), "Tries it".to_owned())).into();
            if id == "asking" {
                m.permissions.retain(|p| p != "lifecycle");
            }
        });
    }
    common::start();
    change_lists();
    let stopped = command_message();
    let operators = std::mem::take(&mut host().operators);
    let (approved, asking) = (results(&dir, "approved"), results(&dir, "asking"));
    common::stop();

    assert_eq!(
        approved,
        [
            "load lists",
            "operator Ok(Some((\"Alex\", 3, true)))",
            "addresses Ok([\"192.0.2.7\"])",
            "set 0",
            "enable lists",
            "ban false Kim 1 7 shop",
            "operator Kim -1 2 1 7 shop",
            "whitelist Kim 1 7 shop",
            "switch true 1 7 shop",
            "message PrivateMessage Players([8, 9])",
        ]
    );
    assert!(stopped, "a plugin stops the message of a command");
    assert_eq!(operators, [(4, 1)], "only with `server.access`");
    let denied = status::DENIED;
    // Without `lifecycle` the other plugin has no name.
    assert_eq!(
        asking,
        [
            "load lists".to_owned(),
            format!("operator Err({denied})"),
            format!("addresses Err({denied})"),
            format!("set {denied}"),
            "enable lists".to_owned(),
            "whitelist Kim 1 7 ".to_owned(),
            "switch true 1 7 ".to_owned(),
        ]
    );
}
