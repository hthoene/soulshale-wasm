//! Many threads of another plugin call a guest without a break: the ticks get their turn after a few
//! of those calls, and a guest that is turned off takes no new one.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use std::time::Duration;

use common::switches::{DISABLE, ask};
use common::{calls, child, host, install, logged, results, run_until, world};
use soulshale_abi::interop::interop_status;
use soulshale_abi::status;

/// So many that one always waited for longer than background threads let the ticks go first.
const THREADS: usize = 30;

#[test]
fn a_busy_guest_answers_the_ticks_and_is_turned_off() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("busy");
    std::fs::create_dir_all(dir.join("busy")).unwrap();
    std::fs::write(dir.join("busy/mode"), "busy").unwrap();
    install(&dir, &wasm, "busy", &[], |_| {});
    common::start();
    let id = child("busy").unwrap().id;
    let count = |line: &str| results(&dir, "busy").iter().filter(|l| *l == line).count();

    let threads: Vec<_> = (0..THREADS)
        .map(|_| {
            std::thread::spawn(|| {
                loop {
                    let (code, _) = calls::call_in(core::ptr::null_mut(), "busy", "work", &[0xa0]);
                    if code != status::OK && code != interop_status::BUSY {
                        return code;
                    }
                }
            })
        })
        .collect();
    std::thread::sleep(Duration::from_millis(900));

    let mut before: Vec<usize> = (0..8)
        .map(|_| {
            let came = count("work");
            // The server waits for this event as long as it takes.
            common::join(world(0));
            count("work") - came
        })
        .collect();
    before.sort_unstable();
    assert_eq!(count("join"), 8);
    assert!(before[5] <= 3, "calls before the tick's: {before:?}");

    let came = count("work");
    ask(DISABLE, "busy");
    run_until(|| {
        common::skip_delays();
        host().children.iter().any(|c| c.id == id && c.removed)
    });
    // The one that ran, and one that began before the layer heard of it.
    assert!(count("work") - came <= 2, "{} more", count("work") - came);
    for t in threads {
        assert_eq!(t.join().unwrap(), status::DISABLED);
    }
    assert_eq!(results(&dir, "busy").last().unwrap(), "disable busy");
    assert!(!logged("crashed"), "{:?}", host().log);
    common::stop();
}
