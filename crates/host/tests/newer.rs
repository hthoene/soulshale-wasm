//! Copies of worlds with a limit, data packs, saved payments, whole records of offline players and
//! the removal of chosen chunks and the places that stay: each reaches the server only with its right, and what a plugin makes
//! up never does.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use common::{global, host, install, logged, results, run_tasks};
use soulshale_abi::status;

/// The calls, the function of the server each reaches, and its right.
const CALLS: [(&str, &str, &str); 8] = [
    ("copy", "worlds.snapshot_limited", "worlds.manage"),
    ("check", "data.begin_check_packs", "data.packs"),
    ("reload", "data.reload_packs", "data.packs"),
    (
        "saved",
        "services.economy_payments_saved",
        "services.provide",
    ),
    ("record", "players.saved_record", "players.offline"),
    ("replace", "players.replace_record", "players.offline"),
    ("remove", "trim.begin_remove_chosen", "trim.delete"),
    ("restore", "trim.begin_restore", "trim.manage"),
];

#[test]
fn new_calls_reach_the_server_only_with_their_right() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("newer");
    // One plugin without a right, and one for each right that has all but it.
    let mut rights: Vec<&str> = CALLS.iter().map(|c| c.2).collect();
    rights.dedup();
    let mut plugins = vec![("all".to_owned(), rights.clone())];
    for right in &rights {
        let others = rights.iter().copied().filter(|r| r != right).collect();
        plugins.push((right.replace('.', "-"), others));
    }
    let grants: String = plugins
        .iter()
        .map(|(id, has)| format!("{id} = {has:?}\n"))
        .collect();
    std::fs::write(dir.join("permissions.toml"), format!("[grants]\n{grants}")).unwrap();
    for (id, has) in &plugins {
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(id).join("mode"), "newer").unwrap();
        install(&dir, &wasm, id, has, |_| {});
    }
    common::start();
    run_tasks(global());
    let calls = std::mem::take(&mut host().calls);
    let packs = std::mem::take(&mut host().packs);
    let seen: Vec<Vec<String>> = plugins.iter().map(|(id, _)| results(&dir, id)).collect();
    let warned: Vec<bool> = rights
        .iter()
        .map(|r| logged(&format!("/wasm grant {} {r}", r.replace('.', "-"))))
        .collect();
    common::stop();

    for ((id, has), lines) in plugins.iter().zip(&seen) {
        let mut expected = vec!["load newer".to_owned(), "enable newer".to_owned()];
        for (what, _, right) in CALLS {
            // The tests' server knows no world, pack or trim.
            let answer = if has.contains(&right) {
                status::NOT_FOUND
            } else {
                status::DENIED
            };
            expected.push(format!("{what} {answer}"));
        }
        // These need no right.
        expected.push(format!("places {}", status::NOT_FOUND));
        expected.push(format!("progress {}", status::NOT_FOUND));
        expected.push(format!("light {}", status::NOT_FOUND));
        let packs = if has.contains(&"data.packs") {
            status::UNSUPPORTED
        } else {
            status::DENIED
        };
        for _ in 0..3 {
            expected.push(format!("check path {packs}"));
            expected.push(format!("reload path {packs}"));
            expected.push(format!("reload path {packs}"));
        }
        let beside = if has.contains(&"data.packs") {
            status::NOT_FOUND
        } else {
            status::DENIED
        };
        expected.push(format!("reload beside {beside}"));
        expected.push(format!("check beside {beside}"));
        expected.push(format!("path beside {packs}"));
        expected.push(format!("waiting check {}", status::UNSUPPORTED));
        expected.push(format!("states {}", status::LIMIT));
        expected.push(format!("piece {}", status::WRONG_PHASE));
        assert_eq!(*lines, expected, "{id}");
    }
    assert!(warned.iter().all(|w| *w), "{rights:?} {warned:?}");
    let reached = |name: &str| calls.iter().filter(|c| **c == name).count();
    for (_, name, right) in CALLS {
        let allowed = plugins.iter().filter(|(_, has)| has.contains(&right));
        // Once more with a place in the order.
        let times = if right == "data.packs" { 2 } else { 1 };
        assert_eq!(reached(name), allowed.count() * times, "{name}");
    }
    // The place arrives as it was named; no path did.
    let enable = |flags, beside: &str| (1, flags, "file/a".to_owned(), beside.to_owned());
    let placed: Vec<_> = packs.iter().filter(|p| p.0 != 0).cloned().collect();
    let of_each = [enable(4, "file/b"), enable(2, "/etc")];
    let allowed = plugins
        .iter()
        .filter(|(_, has)| has.contains(&"data.packs"));
    let expected: Vec<_> = allowed.flat_map(|_| of_each.clone()).collect();
    assert_eq!(placed, expected);
    assert_eq!(reached("trim.begin_places"), plugins.len());
    assert_eq!(reached("worlds.states_at"), 0);
    assert_eq!(reached("data.check_packs"), 0, "it waits");
}
