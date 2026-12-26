//! What a plugin gets of the console: its lines, without those it lacks a capability for, and
//! whether a command was typed there, also from a server that does not tell yet.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use common::{child, console_lines, global, host, install, logged, results, run_tasks};
use soulshale_abi::commands::{Sender, sender, typed};
use soulshale_abi::events::log_flag::{ADDRESS, COMMAND};

const ID: &str = "console";

/// What the plugin reported since the last call.
fn news(dir: &std::path::Path, seen: &mut usize) -> Vec<String> {
    let all = results(dir, ID);
    all[std::mem::replace(seen, all.len())..].to_vec()
}

#[test]
fn a_plugin_gets_of_the_console_what_it_may() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("console");
    std::fs::create_dir_all(dir.join(ID)).unwrap();
    std::fs::write(dir.join(ID).join("mode"), "console").unwrap();
    install(&dir, &wasm, ID, &[], |m| {
        m.optional_permissions = ["server.log", "commands.watch", "players.addresses"]
            .map(|c| (c.to_owned(), "Follows the console".to_owned()))
            .into();
    });
    common::start();
    let mut seen = 0;
    news(&dir, &mut seen);

    let lines = [
        (0, "started"),
        (COMMAND, "Alex issued server command: /login secret"),
        (ADDRESS, "Alex came from 192.0.2.7"),
        (
            COMMAND | ADDRESS,
            "Alex issued server command: /ban-ip 192.0.2.7",
        ),
        (COMMAND, "Alex issued server command: /wasm list"),
    ];
    let grant = |capability| {
        let args = [("plugin", ID), ("capability", capability)];
        assert_eq!(common::wasm_command(7, &args), 1);
        run_tasks(global());
    };
    // Nothing without the operator's word.
    console_lines(&lines, 0);
    assert!(news(&dir, &mut seen).is_empty());
    assert!(logged(&format!("/wasm grant {ID} server.log")));

    grant("server.log");
    news(&dir, &mut seen);
    console_lines(&lines, 2);
    assert_eq!(news(&dir, &mut seen), ["lines [\"started\"] dropped 2"]);
    // A batch without a line for it does not call it; one that counts lines does.
    console_lines(&lines[1..], 0);
    assert!(news(&dir, &mut seen).is_empty());
    console_lines(&lines[1..], 1);
    assert_eq!(news(&dir, &mut seen), ["lines [] dropped 1"]);
    for capability in ["commands.watch", "players.addresses"] {
        assert!(logged(&format!("/wasm grant {ID} {capability}")));
    }

    grant("commands.watch");
    news(&dir, &mut seen);
    console_lines(&lines, 0);
    let expected = format!("lines {:?} dropped 0", [lines[0].1, lines[1].1]);
    assert_eq!(news(&dir, &mut seen), [expected]);
    grant("players.addresses");
    news(&dir, &mut seen);
    console_lines(&lines, 0);
    // Lines of the layer's own command stay the owner's.
    let expected = format!(
        "lines {:?} dropped 0",
        lines[..4].iter().map(|l| l.1).collect::<Vec<_>>()
    );
    assert_eq!(news(&dir, &mut seen), [expected]);

    // Whether a line was typed, in the event and in the plugin's own command.
    common::server_command("who");
    assert_eq!(news(&dir, &mut seen), ["event Some(true)"]);
    let guest = child(ID).unwrap();
    let commands = host().commands.clone();
    let who = commands
        .iter()
        .find(|c| c.plugin == guest.id)
        .unwrap()
        .numbers
        .0;
    let whole = soulshale_abi::size_of::<Sender>();
    let before = u32::try_from(std::mem::offset_of!(Sender, typed)).unwrap();
    for (size, typed, told) in [
        (whole, typed::YES, "Some(true)"),
        (whole, typed::NO, "Some(false)"),
        // An older server does not tell; the command runs all the same.
        (before, typed::YES, "None"),
    ] {
        let run = common::run_command_as((size, sender::CONSOLE, typed), guest.id, who, "who", &[]);
        assert_eq!(run, 1);
        assert_eq!(news(&dir, &mut seen), [format!("command {told}")]);
    }
    // The layer answers a player as one, also with an older server's shorter record.
    host().messages.clear();
    let player = (before, sender::PLAYER, typed::YES);
    common::run_command_as(player, common::LAYER, 1, "wasm", &[]);
    assert!(!host().messages.is_empty());
    common::stop();
}
