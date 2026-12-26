//! What a plugin's callbacks answer when they cannot run, when there is no player, and what
//! happens to the data of callbacks that end while the plugin is busy on another thread.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use std::path::Path;

use common::{child, global, host, install, logged, placeholder, results, run_command, world};
use soulshale_abi::hosting::child_state;
use soulshale_abi::{Uuid, status};

fn mode(dir: &Path, id: &str, extra: &[&str], wasm: &Path) {
    std::fs::create_dir_all(dir.join(id)).unwrap();
    std::fs::write(dir.join(id).join("mode"), id).unwrap();
    install(dir, wasm, id, extra, |_| {});
}

fn count(dir: &Path, id: &str, line: &str) -> usize {
    results(dir, id).iter().filter(|l| *l == line).count()
}

/// Runs the guest's command `busy` on another thread and cancels its tasks on this one meanwhile;
/// this thread must not wait for the command.
fn cancel_while_busy(dir: &Path, id: &str) {
    let plugin = child(id).unwrap().id;
    let before = count(dir, id, "busy");
    let busy = std::thread::spawn(move || run_command(plugin, 1, "busy", &[]));
    while count(dir, id, "busy") == before {
        assert!(!busy.is_finished(), "the command runs");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(common::cancel_tasks(plugin), 100);
    assert!(!busy.is_finished(), "ending callbacks does not wait");
    busy.join().unwrap();
}

#[test]
fn callbacks_that_cannot_run_answer_so() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("answers");
    std::fs::write(
        dir.join("permissions.toml"),
        "[grants]\nanswers = [\"commands.run\", \"services.provide\"]\n",
    )
    .unwrap();
    mode(
        &dir,
        "answers",
        &["commands.run", "services.provide"],
        &wasm,
    );
    mode(&dir, "busy", &[], &wasm);
    mode(&dir, "busy-crash", &[], &wasm);
    common::start();

    // With a player, without one, and a placeholder it does not have, which is no error.
    let player = Some(Uuid::from_u128(7));
    let own = |player, text: &str| placeholder(player, text);
    assert_eq!(own(player, "%own_who%"), (status::OK, Some("7".to_owned())));
    assert_eq!(
        own(None, "%own_who%"),
        (status::OK, Some("nobody".to_owned()))
    );
    assert_eq!(own(player, "%own_what%"), (status::NOT_FOUND, None));
    let plugin = child("answers").unwrap().id;
    let lines: Vec<String> = host()
        .log
        .iter()
        .filter(|(id, level, _)| *id == plugin && *level <= 1)
        .map(|(_, _, m)| m.clone())
        .collect();
    assert!(lines.is_empty(), "a regular answer is no error: {lines:?}");

    // The plugin is busy with the call these come from.
    assert_eq!(run_command(plugin, 1, "outer", &[]), 1);
    let r = results(&dir, "answers");
    assert!(r.iter().any(|l| l == "text Ok(\"%own_who%\")"), "{r:?}");
    assert!(r.iter().any(|l| l == "inner 1 0"), "it failed: {r:?}");
    assert!(!r.iter().any(|l| l == "inner ran"), "{r:?}");
    // Its own economy did nothing: a caller must not take the payment for one that may be made.
    assert!(r.iter().any(|l| l == "pay Err(Busy)"), "{r:?}");
    assert!(!r.iter().any(|l| l == "deposit ran"), "{r:?}");
    let told = host().messages.join("\n");
    assert!(told.contains("answers did not run the command"), "{told}");

    // Freed by the plugin's next run, each once.
    cancel_while_busy(&dir, "busy");
    assert_eq!(count(&dir, "busy", "freed"), 100);
    cancel_while_busy(&dir, "busy");
    assert_eq!(count(&dir, "busy", "freed"), 200);
    // A crashed one frees nothing more: its memory is gone.
    cancel_while_busy(&dir, "busy-crash");
    assert!(logged("busy-crash crashed"));
    assert_eq!(child("busy-crash").unwrap().state, child_state::DISABLED);
    assert_eq!(count(&dir, "busy-crash", "freed"), 0);

    // Stopped with data that waits.
    let plugin = child("busy").unwrap().id;
    let busy = std::thread::spawn(move || run_command(plugin, 1, "busy", &[]));
    while count(&dir, "busy", "busy") == 2 {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    common::cancel_tasks(plugin);
    common::stop();
    busy.join().unwrap();
    common::run_tasks(global());
    common::run_tasks(world(0));
    assert!(count(&dir, "busy", "freed") <= 300);
}
