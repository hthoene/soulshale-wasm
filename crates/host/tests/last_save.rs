//! What plugins hear once the last save of a stop is over: the layer is disabled by then.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use common::{LAYER, chat, child, host, install, results, run_until, world};
use soulshale_abi::hosting::child_state;
use soulshale_abi::status;
use soulshale_wasm_manifest::Threading;

/// The number of `/wasm reload`.
const WASM_RELOAD: u32 = 4;

/// Each plugin that asked hears once how the save ended, in the order it asked, also after a
/// reload and with an instance for each world. Not one whose `disable` crashed. One that hangs is
/// stopped and takes no other's turn. Then it may read saved players with the right for it.
#[test]
fn plugins_hear_of_the_last_save_after_their_disable() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("last-save");
    for (id, mode, threading) in [
        ("a-hangs", "last-save-hang", Threading::Shared),
        ("crashes", "last-save-crash", Threading::Shared),
        ("hears", "last-save", Threading::Shared),
        ("worlds", "last-save", Threading::PerOwner),
    ] {
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(id).join("mode"), mode).unwrap();
        let rights: &[&str] = if id == "worlds" {
            &["players.offline"]
        } else {
            &[]
        };
        install(&dir, &wasm, id, rights, |m| m.threading = threading);
    }
    let grants = "[grants]\nworlds = [\"players.offline\"]\n";
    std::fs::write(dir.join("permissions.toml"), grants).unwrap();
    common::start();
    chat(world(0), "hi");
    let enables = |id: &str| {
        let lines = results(&dir, id);
        lines.iter().filter(|l| *l == "enable last-save").count()
    };
    assert_eq!(enables("worlds"), 2, "one more for the world");
    let before = child("hears").unwrap().id;
    assert_eq!(common::wasm_command(WASM_RELOAD, &[("plugin", "hears")]), 1);
    run_until(|| child("hears").is_some_and(|c| c.id != before && c.state == child_state::ENABLED));
    let asked: Vec<_> = host().last_saves.iter().map(|(p, _)| *p).collect();
    assert_eq!(asked, [LAYER], "the layer asks once for all");

    common::stop();
    let heard = |id: &str| {
        let lines = results(&dir, id);
        let at = lines
            .iter()
            .rposition(|l| l.starts_with("disable "))
            .unwrap();
        lines[at + 1..].to_vec()
    };
    let more = format!("more {}", status::LIMIT);
    assert_eq!(heard("hears"), [more.as_str()]);
    common::last_save(false, "a world");

    let end =
        |read: i32| ["enable", "disable"].map(|asked| format!("{asked}: false \"a world\" {read}"));
    assert_eq!(heard("hears")[1..], end(status::DENIED));
    assert_eq!(
        heard("worlds")[1..],
        end(status::OK),
        "under the layer's id"
    );
    assert_eq!(heard("a-hangs"), ["hangs"]);
    assert_eq!(heard("crashes"), [""; 0]);
    let log = host().log.clone();
    let said = |line: &str| {
        log.iter()
            .any(|(p, _, m)| *p == LAYER && m.starts_with(line))
    };
    assert!(said("hears: heard in enable"), "{log:?}");
    assert!(said("a-hangs failed in its call after the last save"));
    assert!(host().last_saves.is_empty());
}
