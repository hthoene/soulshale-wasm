//! Conformance through WebAssembly: the plugin host's conformance plugin, which calls every
//! function of every interface with empty arguments, built for `wasm32-wasip2` with the guest
//! adapter and run in the layer against the fake host. Each call must answer a status of the
//! ABI without trapping, and a handler it adds in `enable` must get its event.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use common::{chat, child, configure, global, install};
use soulshale_abi::hosting::child_state;

#[test]
fn every_function_answers_through_the_layer() {
    let wasm = common::build_guests(&["soulshale-wasm-conformance"]).remove(0);
    let dir = common::folder("conformance");
    let dangerous: Vec<&str> = soulshale_wasm_manifest::CAPABILITIES
        .iter()
        .filter(|(_, _, _, d)| *d)
        .map(|(_, _, c, _)| *c)
        .collect();
    let mut grants = String::from("[grants]\nconformance = [");
    grants.push_str(
        &dangerous
            .iter()
            .map(|c| format!("\"{c}\""))
            .collect::<Vec<_>>()
            .join(", "),
    );
    grants.push_str("]\n");
    std::fs::write(dir.join("permissions.toml"), grants).unwrap();
    install(&dir, &wasm, "conformance", &dangerous, |_| {});

    common::start();
    let c = child("conformance").expect("the conformance plugin loads");
    assert_eq!(c.state, child_state::ENABLED);
    chat(global(), "hi");
    assert_eq!(configure(), ["https://example.com/pack.zip"]);

    let results = std::fs::read_to_string(dir.join("conformance/conformance.txt"))
        .expect("the conformance plugin wrote its results");
    for line in ["late events.subscribe 0", "late events.handler 0"] {
        assert!(
            results.lines().any(|l| l == line),
            "{line}: late subscription"
        );
    }
    let mut calls = 0;
    for line in results.lines() {
        let status: i32 = line.rsplit(' ').next().unwrap().parse().unwrap();
        assert!(
            (0..=12).contains(&status),
            "{line}: not a status of the ABI"
        );
        calls += 1;
    }
    assert!(
        calls > 2 * 200,
        "both phases call every function ({calls} calls)"
    );
    assert_eq!(
        child("conformance").unwrap().state,
        child_state::ENABLED,
        "it did not trap"
    );
    common::stop();
}
