//! What a guest may do without the owner's approval and what it may not: running commands as
//! another sender, permission nodes that are not its own, letting refused players in, messages
//! to a proxy, commands in the data of blocks, entities and items, and the command lines of
//! others. An older guest whose manifest does not know a capability still loads; the
//! console names what it lacks once, and `/wasm grant` gives it. A guest never gets a folder
//! the layer's package uses.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use common::{
    child, global, host, install, logged, login, packet, player_command, results, run_tasks,
    run_until, server_command, sign_change,
};
use soulshale_abi::events::event::{PLAYER_LOGIN, PLAYER_PRE_LOGIN};
use soulshale_abi::{hosting::child_state, network::packet_state, status};

/// A packet with a command needs the capability for that, a packet without one does not.
fn packets_with_commands(dir: &std::path::Path) {
    let ids = ["packets", "packets-run", "packets-watch"];
    for id in ids {
        let r = results(dir, id);
        for (what, command) in [
            ("chat plain", false),
            ("chat command", false),
            ("command plain", true),
            ("command command", true),
            ("item plain", false),
            ("item command", true),
            ("block plain", true),
        ] {
            let refused = command && id != "packets-run";
            // What the layer lets through ends at the (fake) server.
            let code = if refused {
                status::DENIED
            } else {
                status::NOT_FOUND
            };
            for call in ["receive", "connection"] {
                let line = format!("{call} {what} {code}");
                assert!(r.contains(&line), "{id}: {line}: {r:?}");
            }
        }
    }
    let [without, run, watch] = ids.map(|id| child(id).unwrap().id);
    let play = |plugin, body: &[u8]| packet(plugin, packet_state::PLAY, body);
    // A chat line becomes a command.
    assert_eq!(play(without, b"\0x"), None);
    assert_eq!(play(run, b"\0x").as_deref(), Some(&b"\x01x"[..]));
    // An item becomes a command block.
    assert_eq!(play(run, b"\x02x").as_deref(), Some(&b"\x03x"[..]));
    // Only who may watch commands gets a command, which becomes an item, and a command block,
    // which stays the client's.
    for plugin in [without, run] {
        assert_eq!(play(plugin, b"\x01\x04help"), None);
        assert_eq!(play(plugin, b"\x03x"), None);
    }
    let item = play(watch, b"\x01\x04help");
    assert_eq!(item.as_deref(), Some(&b"\x02\x04help"[..]));
    assert_eq!(play(watch, b"\x03x").as_deref(), Some(&b"\x03x"[..]));
    // The owner's command stays the owner's.
    assert_eq!(play(watch, b"\x01\x09wasm list"), None);
    // The packets that say who joins.
    for state in [packet_state::HANDSHAKE, packet_state::LOGIN] {
        assert_eq!(packet(run, state, b"\0Alex"), None);
        let changed = packet(watch, state, b"\0Alex");
        assert_eq!(changed.as_deref(), Some(&b"\0Admin"[..]));
    }
    for line in [
        "/wasm grant packets commands.run",
        "/wasm grant packets commands.watch",
        "/wasm grant packets-run network.login",
    ] {
        assert!(logged(line), "the console names the capability: {line}");
    }
}

const ID: &str = "guest-powers";
const APPROVALS: [&str; 11] = [
    "commands.watch",
    "commands.run",
    "commands.permissions",
    "network.login",
    "network.proxy",
    "commands.storage",
    "players.addresses",
    "players.cookies",
    "server.settings",
    "data.upgrade",
    "worlds.generator",
];

#[test]
fn a_guest_needs_approval_for_what_an_operator_does() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("approvals");
    std::fs::create_dir_all(dir.join(ID)).unwrap();
    std::fs::write(dir.join(ID).join("mode"), "powers").unwrap();
    // As packed before `commands.run` had a capability of its own.
    install(
        &dir,
        &wasm,
        ID,
        &["commands.write", "worlds.manage"],
        |_| {},
    );
    // Windows itself makes no files with the names of its devices.
    let reserved = ["native", "lang", "data", "assets", "wasm", "nul", "lpt1"];
    let reserved = &reserved[..if cfg!(windows) { 5 } else { 7 }];
    for id in reserved.iter().copied() {
        // The manifest writer takes any id, as a hostile author would.
        install(&dir, &wasm, id, &[], |_| {});
    }
    // A plugin whose file has another name than its id.
    let packed = install(&dir, &wasm, "renamed", &["commands.console"], |_| {});
    std::fs::rename(packed, dir.join("download-7.wasm")).unwrap();
    // Three with raw packets: one may run commands too, one see them and change the login.
    std::fs::write(
        dir.join("permissions.toml"),
        "[grants]\nguest-powers = [\"worlds.manage\"]\npackets = [\"network.packets\"]\n\
         packets-run = [\"network.packets\", \"commands.run\"]\n\
         packets-watch = [\"network.packets\", \"commands.watch\", \"network.login\"]\n",
    )
    .unwrap();
    for (id, more) in [
        ("packets", &[][..]),
        ("packets-run", &["commands.run"]),
        ("packets-watch", &["commands.watch", "network.login"]),
    ] {
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(id).join("mode"), "packets").unwrap();
        install(
            &dir,
            &wasm,
            id,
            &[&["network.packets"], more].concat(),
            |_| {},
        );
    }
    common::start();
    packets_with_commands(&dir);

    for id in reserved.iter().copied() {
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
        format!("grant-many own {}", status::NOT_FOUND),
        format!("grant-many foreign {denied}"),
        format!("upgrade-chunk {denied}"),
        format!("attribute-max {denied}"),
        // Creating worlds does not include taking one over.
        format!("world new {}", status::NOT_FOUND),
        format!("world take-over {denied}"),
        format!("message bungeecord:main {denied}"),
        format!("message BungeeCord {denied}"),
        format!("message powers:sync {}", status::NOT_FOUND),
        format!("run {denied}"),
        format!("storage {denied}"),
        format!("max-players {denied}"),
    ] {
        assert!(r.contains(&line), "{line}: {r:?}");
    }
    for (what, command) in [
        ("command", true),
        ("spawner", true),
        ("sign", true),
        ("function", true),
        ("chest", false),
        ("plain-sign", false),
        ("custom", false),
        ("plain", false),
    ] {
        let mut lines = r
            .iter()
            .filter(|l| l.contains(&format!(" {what} ")))
            .peekable();
        assert!(lines.peek().is_some(), "{what}: {r:?}");
        for line in lines {
            assert_eq!(line.ends_with(&format!(" {denied}")), command, "{line}");
        }
    }
    let plain = Some("[\"plain\",\"\",\"\",\"\"]".to_owned());
    assert_eq!(sign_change(), plain);
    assert_eq!(player_command("login secret"), None);
    assert!(!server_command("help"));
    let typed = |r: Vec<String>| r.into_iter().filter(|l| l.starts_with("typed ")).count();
    assert_eq!(typed(results(&dir, ID)), 0);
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
    for what in [
        "run",
        "grant-many foreign",
        "upgrade-chunk",
        "attribute-max",
        "world take-over",
    ] {
        let line = format!("{what} {}", status::NOT_FOUND);
        assert!(r.contains(&line), "{line}: {r:?}");
    }
    assert_eq!(player_command("help").as_deref(), Some("op Alex"));
    assert!(server_command("help"));
    assert_ne!(sign_change(), plain);
    // The owner's command stays the owner's.
    for line in [
        "wasm disable guest-powers",
        "execute as @a run wasm:wasm list",
    ] {
        assert_eq!(player_command(line), None);
        assert!(!server_command(line));
    }
    assert_eq!(typed(results(&dir, ID)), 1);
    assert_eq!(login(PLAYER_LOGIN, true), (false, None, None));
    assert!(results(&dir, ID).contains(&"address 127.0.0.1".to_owned()));
    let profile = Some("{\"name\":\"Admin\"}".to_owned());
    assert_eq!(login(PLAYER_PRE_LOGIN, false), (false, later, profile));

    // One that is not loaded is found by its id and by the name of its file.
    for name in ["renamed", "download-7"] {
        host().messages.clear();
        assert_eq!(common::wasm_command(4, &[("plugin", name)]), 1);
        run_until(|| host().messages.iter().any(|m| m.contains("did not load")));
        let said = host().messages.join("\n");
        assert!(said.contains("renamed did not load"), "{name}: {said}");
    }
    let grant = [("plugin", "download-7"), ("capability", "commands.console")];
    assert_eq!(common::wasm_command(7, &grant), 1);
    run_tasks(global());
    assert_eq!(child("renamed").unwrap().state, child_state::ENABLED);
    // Approved before its first load.
    let packed = install(&dir, &wasm, "fresh", &["commands.console"], |_| {});
    std::fs::rename(packed, dir.join("download-8.wasm")).unwrap();
    let grant = [("plugin", "fresh"), ("capability", "commands.console")];
    assert_eq!(common::wasm_command(7, &grant), 1);
    run_until(|| child("fresh").is_some_and(|c| c.state == child_state::ENABLED));
    common::stop();
}
