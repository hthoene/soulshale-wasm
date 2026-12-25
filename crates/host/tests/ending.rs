//! What waits for a guest while it is switched off or reloaded ends with it: it neither runs after
//! the guest's `disable`, nor makes a new instance, nor runs in the one that starts afterwards.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use common::switches::{DISABLE, ENABLE, ask};
use common::{background, chat_to, child, host, install, logged, results, run_until, world};
use soulshale_abi::PluginId;
use soulshale_abi::hosting::child_state;
use soulshale_wasm_manifest::Threading;

/// `/wasm reload`.
const RELOAD: u32 = 4;
/// `/wasm enable`.
const WASM_ENABLE: u32 = 5;

fn count(dir: &Path, id: &str, line: &str) -> usize {
    results(dir, id).iter().filter(|l| *l == line).count()
}

fn until(done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed().as_secs() < 60, "it takes too long");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Fires a chat message to `plugin` on another thread, which has begun when this returns.
fn chat(plugin: PluginId, place: Option<u32>, text: &'static str) -> JoinHandle<()> {
    let thread = std::thread::spawn(move || {
        let ctx = place.map_or(background(), world);
        assert_eq!(chat_to(Some(plugin), ctx, text).len(), 1);
    });
    std::thread::sleep(Duration::from_millis(50));
    thread
}

/// Switches `id` off (or reloads it) with three calls that wait for it since its `disable`: the
/// first gets the guest before its instances are taken away, the second after that, and the third
/// is for a world it has no instance of yet.
fn stop_with_waiting_calls(dir: &Path, id: &'static str, reload: bool) {
    let old = child(id).unwrap().id;
    let own_worlds = id == "ends-owner";
    let disables = count(dir, id, "disable ends");
    let go = dir.join(id).join("go");
    let _ = std::fs::remove_file(&go);
    let first_ended = Arc::new(AtomicBool::new(false));
    let calls = {
        let (dir, ended) = (dir.to_owned(), Arc::clone(&first_ended));
        std::thread::spawn(move || {
            until(|| count(&dir, id, "disable ends") > disables);
            let first = chat(old, None, "first");
            let second = chat(old, None, "second");
            let third = own_worlds.then(|| chat(old, Some(1), "third"));
            // Background threads that waited for half a second go before the ticks.
            std::thread::sleep(Duration::from_millis(700));
            std::fs::write(go, "").unwrap();
            first.join().unwrap();
            ended.store(true, Ordering::Release);
            second.join().unwrap();
            if let Some(third) = third {
                third.join().unwrap();
            }
        })
    };
    // The layer takes the instances away only when the first call runs or has ended.
    let folder = dir.to_owned();
    host().on_disabled = Some(Box::new(move || {
        until(|| first_ended.load(Ordering::Acquire) || count(&folder, id, "chat first") > 0);
    }));
    if reload {
        assert_eq!(common::wasm_command(RELOAD, &[("plugin", id)]), 1);
    } else {
        ask(DISABLE, id);
    }
    run_until(|| host().children.iter().any(|c| c.id == old && c.removed));
    calls.join().unwrap();
}

/// The lines of `id` without those of calls that must not run.
fn started(dir: &Path, id: &str) -> (usize, usize) {
    for text in ["first", "second", "third"] {
        assert_eq!(count(dir, id, &format!("chat {text}")), 0, "{id}: {text}");
    }
    (count(dir, id, "load ends"), count(dir, id, "enable ends"))
}

fn runs(id: &str) -> bool {
    child(id).is_some_and(|c| !c.removed && c.state == child_state::ENABLED)
}

#[test]
fn a_waiting_call_ends_with_its_guest() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("ending");
    for (id, mode, threading) in [
        ("ends-shared", "ends", Threading::Shared),
        ("ends-owner", "ends", Threading::PerOwner),
        ("task-shared", "waits", Threading::Shared),
        ("task-owner", "waits", Threading::PerOwner),
    ] {
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(id).join("mode"), mode).unwrap();
        install(&dir, &wasm, id, &[], |m| m.threading = threading);
    }
    common::start();

    for id in ["ends-shared", "ends-owner"] {
        assert_eq!(started(&dir, id), (1, 1));
        stop_with_waiting_calls(&dir, id, false);
        assert_eq!(started(&dir, id), (1, 1), "{id}: no new instance");
        ask(ENABLE, id);
        run_until(|| runs(id));
        stop_with_waiting_calls(&dir, id, true);
        run_until(|| runs(id));
        assert_eq!(started(&dir, id), (3, 3), "{id}: one instance per start");
        assert_eq!(count(&dir, id, "disable ends"), 2);
        let new = child(id).unwrap().id;
        chat(new, None, "after").join().unwrap();
        assert_eq!(count(&dir, id, "chat after"), 1, "{id}: the new one hears");
    }

    // Off and on again while one background task runs and another waits: the running one ends, the
    // waiting one never runs, and the guest starts anew after that.
    for id in ["task-shared", "task-owner"] {
        let old = child(id).unwrap().id;
        let running = common::run_background(old);
        until(|| count(&dir, id, "waits") == 1);
        let waiting = common::run_background(old);
        std::thread::sleep(Duration::from_millis(50));
        ask(DISABLE, id);
        common::run_tasks(common::global());
        assert!(runs(id), "{id}: it is not off before its task ends");
        // `/wasm enable` goes through the server meanwhile, as for one that is off.
        host().console.clear();
        let args = [("plugin", id)];
        assert_eq!(common::wasm_command(WASM_ENABLE, &args), 1);
        assert_eq!(
            host().console,
            [format!("soulshale plugins enable wasm:{id}")]
        );
        ask(ENABLE, id);
        run_until(|| {
            common::skip_delays();
            runs(id) && child(id).unwrap().id != old
        });
        running.join().unwrap();
        waiting.join().unwrap();
        for (line, times) in [
            ("waits", 1),
            ("woke", 1),
            ("disable waits", 1),
            ("load waits", 2),
            ("enable waits", 2),
        ] {
            assert_eq!(count(&dir, id, line), times, "{id}: {line}");
        }
    }
    for wrong in ["crashed", "load failed", "did not start", "WrongPhase"] {
        assert!(!logged(wrong), "{:?}", host().log);
    }
    for id in ["ends-shared", "ends-owner"] {
        std::fs::write(dir.join(id).join("go"), "").unwrap();
    }
    common::stop();
}
