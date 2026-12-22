//! What a guest may do without the owner's approval and what it may not: running commands as
//! another sender, permission nodes that are not its own, letting refused players in, messages
//! to a proxy. An older guest whose manifest does not know a capability still loads; the
//! console names what it lacks once, and `/wasm grant` gives it. A guest never gets a folder
//! the layer's package uses.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use common::{
    child, global, host, install, logged, login, player_command, results, run_tasks, server_command,
};
use soulshale_abi::events::event::{PLAYER_LOGIN, PLAYER_PRE_LOGIN};
use soulshale_abi::{hosting::child_state, status};

const ID: &str = "guest-powers";
const APPROVALS: [&str; 8] = [
    "commands.run",
    "commands.permissions",
    "network.login",
    "network.proxy",
    "commands.storage",
    "players.addresses",
    "players.cookies",
    "server.settings",
];

#[test]
fn a_guest_needs_approval_for_what_an_operator_does() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("approvals");
    std::fs::create_dir_all(dir.join(ID)).unwrap();
    std::fs::write(dir.join(ID).join("mode"), "powers").unwrap();
    // As packed before `commands.run` had a capability of its own.
    install(&dir, &wasm, ID, &["commands.write"], |_| {});
    let reserved = ["native", "lang", "data", "assets", "wasm", "nul", "lpt1"];
    for id in reserved {
        // The manifest writer takes any id, as a hostile author would.
        install(&dir, &wasm, id, &[], |_| {});
    }
    common::start();

    for id in reserved {
        assert!(child(id).is_none(), "{id} does not load");
        assert!(!dir.join(id).exists(), "{id} gets no folder");
        assert!(logged(&format!("\"{id}\" is reserved")), "{id}");
    }

    assert_eq!(child(ID).unwrap().state, child_state::ENABLED);
    run_tasks(global());
    let denied = status::DENIED;
    let r = results(&dir, ID);
    for line in [
        format!("default minecraft.command.op {denied}"),
        format!("grant minecraft.command.op {denied}"),
        format!("default other.use {denied}"),
        format!("grant other.use {denied}"),
        // Its own node and channel reach the (fake) server.
        format!("default guest-powers.use {}", status::NOT_FOUND),
        format!("grant guest-powers.use {}", status::NOT_FOUND),
        format!("message bungeecord:main {denied}"),
        format!("message BungeeCord {denied}"),
        format!("message powers:sync {}", status::NOT_FOUND),
        format!("run {denied}"),
        format!("cookies {denied}"),
        format!("storage {denied}"),
        format!("max-players {denied}"),
    ] {
        assert!(r.contains(&line), "{line}: {r:?}");
    }
    assert_eq!(player_command("help"), None);
    assert!(!server_command("wasm disable guest-powers"));
    let later = Some("later".to_owned());
    assert_eq!(login(PLAYER_LOGIN, true), (true, None, None));
    assert!(results(&dir, ID).contains(&"address ".to_owned()));
    let before = login(PLAYER_PRE_LOGIN, false);
    assert_eq!(before, (false, later.clone(), None));
    assert_eq!(child(ID).unwrap().state, child_state::ENABLED, "no crash");
    for cap in APPROVALS {
        let line = format!("/wasm grant {ID} {cap}");
        let lines = |m: &str| m.contains(&line);
        let said = host().log.iter().filter(|(_, _, m)| lines(m)).count();
        assert_eq!(said, 1, "{cap}");
    }

    // The owner approves: `/wasm grant` reloads the guest with the capability.
    std::fs::remove_file(dir.join(ID).join("result.txt")).unwrap();
    for cap in APPROVALS {
        let args = [("plugin", ID), ("capability", cap)];
        assert_eq!(common::wasm_command(7, &args), 1);
        run_tasks(global());
    }
    std::fs::remove_file(dir.join(ID).join("result.txt")).unwrap();
    assert_eq!(common::wasm_command(4, &[("plugin", ID)]), 1);
    run_tasks(global());
    run_tasks(global());
    let r = results(&dir, ID);
    assert!(!r.is_empty() && !r.iter().any(|l| l.ends_with(&format!(" {denied}"))));
    assert!(r.contains(&format!("run {}", status::NOT_FOUND)), "{r:?}");
    assert_eq!(player_command("help").as_deref(), Some("op Alex"));
    assert!(server_command("help"));
    assert_eq!(login(PLAYER_LOGIN, true), (false, None, None));
    assert!(results(&dir, ID).contains(&"address 127.0.0.1".to_owned()));
    let profile = Some("{\"name\":\"Admin\"}".to_owned());
    assert_eq!(login(PLAYER_PRE_LOGIN, false), (false, later, profile));
    common::stop();
}
