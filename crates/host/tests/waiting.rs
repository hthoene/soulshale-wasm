//! While a background task of a guest waits, the other guests, the worlds and the server's own
//! work go on, for shared and for per-owner guests. What the guest itself misses is cancelled,
//! runs later or waits; nothing is let through and nothing is lost.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use std::path::Path;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use common::{chat_to, child, global, host, install, logged, results, run_tasks, world};
use soulshale_abi::Ctx;
use soulshale_wasm_manifest::Threading;

/// Shorter than the task of the mode `waits` sleeps.
const SOON: Duration = Duration::from_millis(1000);

/// The id, mode and threading of each guest.
const GUESTS: [(&str, &str, Threading); 4] = [
    ("waits-shared", "waits", Threading::Shared),
    ("other-shared", "event", Threading::Shared),
    ("waits-owner", "waits", Threading::PerOwner),
    ("other-owner", "event", Threading::PerOwner),
];

fn count(dir: &Path, id: &str, line: &str) -> usize {
    results(dir, id).iter().filter(|l| *l == line).count()
}

/// Starts the background task of `id` and returns once it waits.
fn wait_in(dir: &Path, id: &str) -> JoinHandle<()> {
    let before = count(dir, id, "waits");
    let task = common::run_background(child(id).unwrap().id);
    while count(dir, id, "waits") == before {
        assert!(!task.is_finished(), "the task ended early");
        std::thread::sleep(Duration::from_millis(1));
    }
    task
}

/// Fires a chat message to `id` alone; whether it was cancelled, and the time that took.
fn chat(id: &str, ctx: Ctx, text: &str) -> (bool, Duration) {
    let start = Instant::now();
    let after = chat_to(Some(child(id).unwrap().id), ctx, text);
    assert_eq!(after.len(), 1, "{id} has a handler");
    (after[0].1, start.elapsed())
}

#[test]
fn a_waiting_task_holds_up_only_its_own_guest() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("waiting");
    for (id, mode, threading) in GUESTS {
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(id).join("mode"), mode).unwrap();
        install(&dir, &wasm, id, &[], |m| m.threading = threading);
    }
    // One built with the first release, which knows nothing of this.
    std::fs::copy(
        common::repo().join("tests/guests/released/built-with-0.1.1.wasm"),
        dir.join("released.wasm"),
    )
    .unwrap();
    common::start();
    // The per-owner guests' instances of the world.
    for (id, ..) in GUESTS {
        chat(id, world(0), "first");
    }

    // Every other guest runs, in a world and outside of one.
    for waits in ["waits-shared", "waits-owner"] {
        let task = wait_in(&dir, waits);
        for id in ["other-shared", "other-owner", "released"] {
            for ctx in [world(0), global()] {
                let (cancelled, took) = chat(id, ctx, "beside");
                assert_eq!(cancelled, id != "released", "{id} decides");
                assert!(took < SOON, "{id} waited {took:?} for {waits}");
            }
        }
        assert!(!task.is_finished(), "{waits}: its task waits still");
        task.join().unwrap();
    }

    // An event on a thread of its own waits for its guest, and nobody waits for that thread.
    for waits in ["waits-shared", "waits-owner"] {
        let task = wait_in(&dir, waits);
        let before = count(&dir, waits, "configure");
        let beside = std::thread::spawn(common::configure);
        std::thread::sleep(Duration::from_millis(100));
        assert!(!beside.is_finished(), "it waits for {waits}");
        for id in ["other-shared", "other-owner"] {
            let (_, took) = chat(id, global(), "beside");
            assert!(took < SOON, "{id} waited {took:?} for a client of {waits}");
        }
        assert!(!task.is_finished(), "{waits}: its task waits still");
        beside.join().unwrap();
        task.join().unwrap();
        assert_eq!(count(&dir, waits, "configure"), before + 1);
    }

    // A chat handler beside the ticks that waits holds up nobody else either.
    for waits in ["waits-shared", "waits-owner"] {
        let plugin = child(waits).unwrap().id;
        let subs = |flag| {
            let host = host();
            let mut of_guest = host.subs.iter().filter(|s| s.plugin == plugin);
            of_guest.any(|s| s.spec.flags & flag != 0)
        };
        assert!(subs(soulshale_abi::events::subscribe_flag::BESIDE_TICKS));
        let beside = std::thread::spawn(move || common::chat_beside(plugin, "asks"));
        while count(&dir, waits, "chat asks") == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        for id in ["other-shared", "other-owner"] {
            for ctx in [world(0), global()] {
                let (cancelled, took) = chat(id, ctx, "beside");
                assert!(cancelled && took < SOON, "{id} waited {took:?} for {waits}");
            }
        }
        assert!(!beside.is_finished(), "{waits}: its handler waits still");
        assert!(!beside.join().unwrap()[0].1);
        assert_eq!(count(&dir, waits, "chat waited"), 1);
    }

    // Its own events are cancelled after a moment, and soon at once.
    let task = wait_in(&dir, "waits-shared");
    let (cancelled, took) = chat("waits-shared", world(0), "own");
    assert!(cancelled && took < SOON, "{cancelled} after {took:?}");
    let start = Instant::now();
    for _ in 0..20 {
        assert!(chat("waits-shared", world(0), "own").0);
    }
    // Its tasks: one that runs once runs later, one that repeats misses the run.
    run_tasks(global());
    run_tasks(global());
    assert!(start.elapsed() < SOON, "{:?}", start.elapsed());
    assert!(!task.is_finished());
    assert_eq!(count(&dir, "waits-shared", "chat own"), 0);
    assert_eq!(count(&dir, "waits-shared", "once"), 0);
    assert_eq!(count(&dir, "waits-shared", "freed"), 0);
    assert_eq!(count(&dir, "waits-shared", "tick"), 0);
    assert!(logged("waits-shared: a background task keeps it busy"));
    // An event that cannot be cancelled waits: it is not lost.
    common::join(world(0));
    assert!(count(&dir, "waits-shared", "join") == 1 && count(&dir, "waits-shared", "woke") == 3);
    task.join().unwrap();
    for t in &mut host().tasks {
        t.spec.delay_ticks = 0;
    }
    run_tasks(global());
    run_tasks(global());
    assert_eq!(count(&dir, "waits-shared", "once"), 1);
    assert_eq!(count(&dir, "waits-shared", "freed"), 1);
    assert_eq!(count(&dir, "waits-shared", "tick"), 2);
    assert!(!chat("waits-shared", world(0), "after").0);
    assert_eq!(count(&dir, "waits-shared", "chat after"), 1);

    // A per-owner guest's instance of a world runs beside its own task.
    let task = wait_in(&dir, "waits-owner");
    let (cancelled, took) = chat("waits-owner", world(0), "world");
    assert!(!cancelled && took < SOON, "{cancelled} after {took:?}");
    assert_eq!(count(&dir, "waits-owner", "chat world"), 1);
    assert!(chat("waits-owner", global(), "global").0);
    task.join().unwrap();

    // A reload waits for the task without holding up anybody.
    let old = child("waits-shared").unwrap().id;
    let task = wait_in(&dir, "waits-shared");
    assert_eq!(common::wasm_command(4, &[("plugin", "waits-shared")]), 1);
    let start = Instant::now();
    for _ in 0..3 {
        common::skip_delays();
        run_tasks(global());
    }
    assert!(start.elapsed() < SOON, "{:?}", start.elapsed());
    assert_eq!(child("waits-shared").unwrap().id, old);
    common::run_background(old).join().unwrap();
    task.join().unwrap();
    assert_eq!(count(&dir, "waits-shared", "waits"), 4, "no new task began");
    assert_eq!(count(&dir, "waits-shared", "disable waits"), 0);
    common::run_until(|| {
        common::skip_delays();
        child("waits-shared").unwrap().id != old
    });
    assert_eq!(count(&dir, "waits-shared", "disable waits"), 1);

    // The server's stop lets it end, and calls `disable`.
    let task = wait_in(&dir, "waits-shared");
    common::stop();
    task.join().unwrap();
    let lines = results(&dir, "waits-shared");
    assert_eq!(lines.iter().filter(|l| *l == "woke").count(), 5);
    assert_eq!(lines.iter().filter(|l| *l == "disable waits").count(), 2);
    assert!(!logged("crashed"), "{:?}", host().log);
}
