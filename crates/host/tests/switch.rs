//! `/soulshale plugins disable|enable` for a guest, as the server asks the layer for it: a guest
//! that is off is stopped and removed, stays off after a reload and at the next start, and
//! starts again from its file; `/wasm enable` of it goes through the server.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use common::switches::{DISABLE, ENABLE, ask_old, ask_ticket, ends, told};
use common::{child, global, host, install, logged, run_until, wasm_command};
use soulshale_abi::hosting::child_state;

/// The numbers of `/wasm enable` and `/wasm disable`.
const WASM_ENABLE: u32 = 5;
const WASM_DISABLE: u32 = 6;

/// `manager_end` of the service.
const OFF: u32 = 0;
const ON: u32 = 1;
const FAILED: u32 = 2;
/// `plugin_state` of `soulshale.lifecycle`.
const RUNNING: u32 = 0;
const DISABLED: u32 = 1;
const BROKEN: u32 = 2;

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
    ask_ticket(DISABLE, "first", 7);
    assert_eq!(ends(), [], "it ends after its last calls");
    run_until(|| logged("first is disabled and stays off"));
    assert_eq!(ends(), [(7, OFF, String::new())]);
    let first = child("first").unwrap();
    assert!(first.removed);
    assert!(host().subs.iter().all(|s| s.plugin != first.id));
    assert!(host().tasks.iter().all(|t| t.plugin != first.id));
    assert_eq!(listeners(), 1);
    ask_ticket(ENABLE, "first", 8);
    run_until(|| logged("first did not load: it is turned off"));
    let refused = ends();
    assert!(
        matches!(&refused[..], [(8, FAILED, why)] if why.contains("turned off")),
        "{refused:?}"
    );
    assert!(!runs("first"));

    // `/wasm enable` asks the server, and the answer goes to the player who asked.
    let args = [("plugin", "first")];
    assert_eq!(wasm_command(WASM_ENABLE, &args), 1);
    assert_eq!(host().console, ["soulshale plugins enable wasm:first"]);
    host().off.retain(|id| id != "first");
    host().messages.clear();
    ask_ticket(ENABLE, "first", 9);
    run_until(|| runs("first"));
    assert_eq!(ends(), [(9, ON, String::new())]);
    assert!(host().messages.iter().any(|m| m.contains("is enabled")));
    assert_eq!(listeners(), 2);

    // A pause holds until the next start, and the server ends it too.
    assert_eq!(wasm_command(WASM_DISABLE, &args), 1);
    let said = host().messages.last().cloned().unwrap();
    assert!(said.contains("until the next start"), "{said}");
    assert_eq!(listeners(), 1);
    ask_ticket(ENABLE, "first", 10);
    run_until(|| runs("first"));
    assert_eq!(ends(), [(10, ON, String::new())]);
    assert_eq!(listeners(), 2);

    // A file that is no plugin is listed with the reason, one that is gone no more.
    std::fs::write(dir.join("broken.wasm"), "no plugin").unwrap();
    ask_ticket(ENABLE, "broken", 11);
    run_until(|| logged("broken did not load"));
    let failed = ends();
    assert!(matches!(&failed[..], [(11, FAILED, why)] if !why.is_empty()));
    let state_of = |id: &str| {
        let list = told().into_iter().filter(|p| p.0 == id);
        list.map(|(_, state, _, file)| (state, file.ends_with(&format!("{id}.wasm"))))
            .collect::<Vec<_>>()
    };
    assert_eq!(state_of("first"), [(RUNNING, true)]);
    assert_eq!(state_of("third"), [(DISABLED, true)]);
    assert_eq!(state_of("broken"), [(BROKEN, true)]);
    std::fs::remove_file(dir.join("broken.wasm")).unwrap();
    ask_ticket(ENABLE, "broken", 12);
    run_until(|| told().iter().all(|p| p.0 != "broken"));
    assert!(matches!(&ends()[..], [(12, FAILED, _)]));

    // A server of before knows no tickets.
    host().off.push("first".to_owned());
    ask_old(DISABLE, "first");
    run_until(|| !runs("first"));
    assert_eq!(state_of("first"), [(DISABLED, true)]);
    assert_eq!(ends(), []);
    common::stop();
}
