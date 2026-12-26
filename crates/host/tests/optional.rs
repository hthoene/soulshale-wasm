//! Capabilities a plugin runs without (`optional-permissions`): it loads, `/wasm info` shows what
//! each is for, and the plugin asks which it has (`granted`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use common::{child, global, host, install, logged, player_command, results, run_tasks};
use soulshale_abi::hosting::child_state;

const ID: &str = "optional";

/// The text of a message as a player sees it, without what appears on hovering.
fn shown(json: &str) -> String {
    let parts = json.replace("\"value\":{\"text\":", "");
    let texts = parts.split("{\"text\":\"").skip(1);
    texts.filter_map(|p| p.split('"').next()).collect()
}

#[test]
fn a_plugin_runs_without_its_optional_capabilities() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("optional");
    std::fs::create_dir_all(dir.join(ID)).unwrap();
    std::fs::write(dir.join(ID).join("mode"), "optional").unwrap();
    install(&dir, &wasm, ID, &[], |m| {
        let why = "Refuses\n\u{1b}[31mcommands in a region";
        m.optional_permissions = [
            ("commands.watch", why),
            ("commands.run", "Signs with commands"),
            ("from.a.newer.layer", "Something new"),
        ]
        .map(|(c, reason)| (c.to_owned(), reason.to_owned()))
        .into();
    });
    common::start();

    assert_eq!(child(ID).unwrap().state, child_state::ENABLED);
    assert!(logged("runs without `from.a.newer.layer`"));
    let asked = |watch: bool| {
        let r = results(&dir, ID);
        let place = r.iter().rposition(|l| l == "load optional").unwrap();
        let expected = [
            format!("commands.watch {watch}"),
            "commands.run false".to_owned(),
            "storage true".to_owned(),
            "no.such false".to_owned(),
            " false".to_owned(),
        ];
        assert_eq!(r[place + 1..place + 6], expected);
    };
    asked(false);
    let info = || {
        host().messages.clear();
        assert_eq!(common::wasm_command(2, &[("plugin", ID)]), 1);
        shown(&host().messages.join(""))
    };
    let said = info();
    for part in [
        "commands.watch · not granted",
        " · Refuses commands in a region",
        "commands.run · not granted",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert!(!said.contains("newer.layer"), "{said}");

    // It uses the capability without asking: the console says once what is missing, and nothing
    // any more once the owner grants it.
    let warned = || {
        let h = host();
        let line = format!("/wasm grant {ID} commands.watch");
        h.log.iter().filter(|(_, _, m)| m.contains(&line)).count()
    };
    let typed = || results(&dir, ID).iter().any(|l| l == "typed login secret");
    player_command("login secret");
    assert_eq!((typed(), warned()), (false, 1));
    let grant = |capability| {
        let args = [("plugin", ID), ("capability", capability)];
        assert_eq!(common::wasm_command(7, &args), 1);
        run_tasks(global());
    };
    grant("commands.watch");
    asked(true);
    player_command("login secret");
    assert_eq!((typed(), warned()), (true, 1));
    let said = info();
    assert!(said.contains("commands.watch · granted"), "{said}");

    // The right to call a plugin counts without a reload.
    let guest = child(ID).unwrap();
    let ask = || {
        let commands = host().commands.clone();
        let ask = commands.iter().find(|c| c.plugin == guest.id).unwrap();
        common::run_command(guest.id, ask.numbers.0, "ask", &[]);
        results(&dir, ID).pop().unwrap()
    };
    assert_eq!(ask(), "plugins.call.shop false");
    grant("plugins.call.shop");
    assert_eq!(child(ID).unwrap().id, guest.id, "no reload");
    assert_eq!(ask(), "plugins.call.shop true");
    common::stop();
}
