//! What a guest gets at most and what happens around it: its folder, its lines in the log, an
//! event it changed before it failed, the events that stay cancelled while it is crashed and its
//! new start, answers to forms, and which file a plugin id belongs to.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use std::path::Path;

use common::{chat, child, global, host, install, logged, results, wasm_command, world};
use soulshale_abi::events::gameplay_action::{HANGING_BREAK, HANGING_PLACE};
use soulshale_abi::hosting::{child_flag, child_state};

/// Plugins whose `cancel-on-crash` names no event: their id, the name and what the console says.
const NO_EVENTS: [(&str, &str, &str); 4] = [
    ("typo", "PLAYER_CHATS", "the unknown event PLAYER_CHATS"),
    (
        "typo-action",
        "GAMEPLAY_ACTION.HANGING_BRAKE",
        "the unknown action GAMEPLAY_ACTION.HANGING_BRAKE",
    ),
    (
        "other-kind",
        "GAMEPLAY_ACTION.ENTITY_MOVE",
        "which comes as the event ENTITY_MOVE",
    ),
    (
        "no-actions",
        "PLAYER_CHAT.HANGING_BREAK",
        "the unknown event PLAYER_CHAT.HANGING_BREAK",
    ),
];

fn mode(dir: &Path, id: &str, mode: &str) {
    std::fs::create_dir_all(dir.join(id)).unwrap();
    std::fs::write(dir.join(id).join("mode"), mode).unwrap();
}

#[test]
fn guests_stay_within_their_limits() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("limits");
    std::fs::write(
        dir.join("permissions.toml"),
        "[grants]\nshop = [\"commands.console\"]\n[limits.disk]\nstorage = 1\nfiles = 20\n[limits.commands]\ndeadline = 1000\n",
    )
    .unwrap();
    for id in ["disk", "flood", "forms", "commands"] {
        mode(&dir, id, id);
        install(&dir, &wasm, id, &[], |_| {});
    }
    mode(&dir, "a-fail", "fail");
    install(&dir, &wasm, "a-fail", &[], |_| {});
    mode(&dir, "b-guard", "event-trap");
    install(&dir, &wasm, "b-guard", &[], |m| {
        let names = ["PLAYER_CHAT", "GAMEPLAY_ACTION.HANGING_BREAK"];
        m.cancel_on_crash = names.map(str::to_owned).to_vec();
    });
    for (id, name, _) in NO_EVENTS {
        install(&dir, &wasm, id, &[], |m| {
            m.cancel_on_crash = vec![name.to_owned()];
        });
    }
    mode(&dir, "shop", "shop");
    install(&dir, &wasm, "shop", &[], |m| m.separate_values = true);
    common::start();
    // The wish for values per world reaches the server from the one that has it.
    for (id, asks) in [("shop", true), ("disk", false)] {
        let flags = child(id).unwrap().flags;
        assert_eq!(flags & child_flag::SEPARATE_VALUES != 0, asks, "{id}");
    }

    folder_and_log(&dir);
    failed_and_crashed(&dir);

    // Only the answers to its own forms.
    let sent = results(&dir, "forms");
    let sent = sent.iter().find_map(|l| l.strip_prefix("sent ")).unwrap();
    let form: u32 = sent.parse().unwrap();
    common::answer_form(form + 1);
    common::answer_form(form);
    let r = results(&dir, "forms");
    let answers: Vec<_> = r.iter().filter(|l| l.starts_with("answer ")).collect();
    assert_eq!(answers, [&format!("answer {form}")]);

    commands_come_and_go(&dir);
    ids_belong_to_files(&dir, &wasm);
    common::stop();
}

/// Commands a guest adds and removes while it runs, and suggestions it finds off the tick for the
/// last word, all without a capability.
fn commands_come_and_go(dir: &Path) {
    common::run_tasks(global());
    let guest = child("commands").unwrap();
    // More often than the callbacks a guest may have.
    let r = results(dir, "commands");
    assert!(r.iter().any(|l| l == "toggled 11000"), "{r:?}");
    let own: Vec<_> = host()
        .commands
        .iter()
        .filter(|c| c.plugin == guest.id)
        .cloned()
        .collect();
    let [late] = own.as_slice() else {
        panic!("one command is left, not {}", own.len());
    };
    assert_eq!(late.name, "late");
    let waits = soulshale_abi::commands::command_flag::ASYNC_SUGGEST;
    assert_eq!(late.spec.flags, waits);
    let (first, _) = late.numbers;
    assert_eq!(common::run_command(guest.id, first, "late", &[]), 1);
    let (_, provider) = late.numbers;
    let two = || vec!["two".to_owned()];
    let asked = common::ask_suggestions(late, provider, "one t");
    assert_eq!(asked, (0, 4, true, two()));
    let asked = common::ask_suggestions(late, provider, "é t");
    assert_eq!(asked, (0, 3, false, two()));
    let r = results(dir, "commands");
    assert!(r.iter().any(|l| l == "inside true"), "{r:?}");
}

fn folder_and_log(dir: &Path) {
    // 1 MiB, less what the test itself put there, in pieces of 64 KiB; 20 files.
    let r = results(dir, "disk");
    for line in ["chunks 15", "reads true", "again true"] {
        assert!(r.iter().any(|l| l == line), "{line}: {r:?}");
    }
    let files = r.iter().find_map(|l| l.strip_prefix("files ")).unwrap();
    assert!((12..20).contains(&files.parse::<u32>().unwrap()), "{r:?}");
    assert!(std::fs::read_dir(dir.join("disk")).unwrap().count() <= 20);
    assert!(logged("disk: its folder"), "the console says which limit");
    assert!(logged("`storage` under [limits.disk]"));

    // Standard output and the log together: a burst, then nothing.
    let h = host();
    let lines = |what: &str| h.log.iter().filter(|(_, _, m)| m.starts_with(what)).count();
    assert!(
        (990..1100).contains(&lines("flood ")),
        "{}",
        lines("flood ")
    );
    assert!(h.log.iter().any(|(_, _, m)| m == "red"), "a plain line");
    drop(h);
    assert!(logged("flood logs more than 50 lines a second"));
}

fn failed_and_crashed(dir: &Path) {
    let actions = || [HANGING_BREAK, HANGING_PLACE].map(common::gameplay_action);
    assert_eq!(actions(), [false, false], "it runs");

    // A handler that cancels and then fails: the event stays cancelled.
    let fail = child("a-fail").unwrap();
    assert_eq!(chat(world(0), "hi").first(), Some(&(fail.id, true)));
    assert_eq!(fail.state, child_state::ENABLED, "an error is no crash");
    assert_eq!(wasm_command(6, &[("plugin", "a-fail")]), 1);

    // A crash: the events the manifest names stay cancelled, now and until it runs again.
    for (id, name, why) in NO_EVENTS {
        assert!(child(id).is_none(), "{name} refuses the load");
        assert!(logged(why), "{name}");
    }
    let guard = child("b-guard").unwrap();
    for _ in 0..3 {
        assert_eq!(chat(world(0), "hi"), [(guard.id, true)]);
        common::run_tasks(global());
    }
    assert!(logged("b-guard crashed"));
    assert_eq!(actions(), [true, false], "only the action it names");
    let crashed = child("b-guard").unwrap();
    assert!(!crashed.removed);
    assert_eq!(crashed.state, 3, "called, but not running for the server");
    let loads = |dir| {
        let r = results(dir, "b-guard");
        r.iter().filter(|l| l.starts_with("load ")).count()
    };
    assert_eq!(loads(dir), 1);

    // It starts again after a while, later after each crash, and at last stays off.
    for (n, delay) in [(2, 200), (3, 1200), (4, 6000)] {
        assert_eq!(common::skip_delays(), [delay]);
        common::run_until(|| loads(dir) == n);
        assert!(child("b-guard").unwrap().id != guard.id);
        let now = child("b-guard").unwrap();
        assert_eq!(now.state, child_state::ENABLED);
        assert_eq!(chat(world(0), "hi"), [(now.id, true)]);
        common::run_tasks(global());
    }
    assert!(common::skip_delays().is_empty());
    assert!(logged("b-guard crashed 4 times and stays off"));
    let off = child("b-guard").unwrap();
    assert_eq!(chat(world(0), "hi"), [(off.id, true)], "still cancelled");
}

fn ids_belong_to_files(dir: &Path, wasm: &Path) {
    let first = child("shop").unwrap();
    assert!(
        !first.removed,
        "a file from before the records keeps its id"
    );
    // Another file with the id of the first one, which is still there.
    let elsewhere = dir.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let packed = install(&elsewhere, wasm, "shop", &[], |m| {
        m.version = "9".to_owned();
    });
    std::fs::rename(packed, dir.join("other.wasm")).unwrap();
    let loads = || {
        let r = results(dir, "shop");
        r.iter().filter(|l| *l == "load shop").count()
    };
    let reload = |id: &str, done: &dyn Fn() -> bool| {
        assert_eq!(wasm_command(4, &[("plugin", id)]), 1);
        common::run_until(done);
    };
    std::fs::remove_file(dir.join("shop.wasm")).unwrap();
    reload("shop", &|| child("shop").unwrap().removed);
    let asked = || logged("run `/wasm approve other`");
    reload("other", &asked);
    assert!(logged("the id `shop` belongs to the file shop.wasm"));
    assert!(logged("the capabilities commands.console and the folder"));
    assert_eq!(loads(), 1, "it does not run");
    // The operator agrees: it has the id, its grants and its folder.
    assert_eq!(wasm_command(8, &[("plugin", "nobody")]), 0);
    assert_eq!(wasm_command(8, &[("plugin", "other")]), 1);
    common::run_until(|| loads() == 2);
    assert_eq!(child("shop").unwrap().state, child_state::ENABLED);
    let files = std::fs::read_to_string(dir.join("files.toml")).unwrap();
    assert!(files.contains("file = \"other\""), "{files}");
    // A new version of it under the same name needs nothing.
    let packed = install(&elsewhere, wasm, "shop", &[], |m| {
        m.version = "10".to_owned();
    });
    std::fs::rename(packed, dir.join("other.wasm")).unwrap();
    reload("shop", &|| loads() == 3);
    assert_eq!(child("shop").unwrap().state, child_state::ENABLED);
}
