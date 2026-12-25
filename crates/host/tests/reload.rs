//! What a guest leaves behind when it is reloaded: nothing, also when it has commands, which the
//! server never drops, and when one of them runs meanwhile.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use std::sync::{Arc, Weak};

use common::{child, host, install, results, run_command, run_until, wasm_command};
use soulshale_abi::status;

const ID: &str = "slow";

/// The memory of this process, in KiB.
fn memory() -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
    line.trim().strip_suffix(" kB")?.parse().ok()
}

/// Reloads the guest and answers the child id of the build before.
fn reload() -> u32 {
    let old = child(ID).unwrap().id;
    assert_eq!(wasm_command(4, &[("plugin", ID)]), 1);
    // It looks again some ticks later while one of the guest's calls runs.
    run_until(|| {
        common::skip_delays();
        child(ID).unwrap().id != old
    });
    old
}

#[test]
fn a_reload_leaves_nothing_of_the_old_build() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("reload");
    std::fs::create_dir_all(dir.join(ID)).unwrap();
    std::fs::write(dir.join(ID).join("mode"), ID).unwrap();
    let file = install(&dir, &wasm, ID, &[], |_| {});
    common::start();
    let layer = soulshale_wasm::layer().unwrap();
    let watch = || Arc::downgrade(&layer.guest(ID).unwrap());
    let alive = |builds: &[Weak<_>]| builds.iter().filter(|b| b.strong_count() > 0).count();

    let mut builds = Vec::new();
    let mut before = None;
    for n in 0..25 {
        if n == 5 {
            before = memory();
        }
        builds.push(watch());
        let old = reload();
        // The server still has the command: it does not reach the old build, nor the new one.
        assert_eq!(run_command(old, 1, ID, &[]), 0);
        let late = host().commands.iter().rfind(|c| c.plugin == old).cloned();
        let late = late.unwrap();
        let (s, _, _, list) = common::ask_suggestions(&late, 1, "one t");
        assert_eq!((s, list.len()), (status::DISABLED, 0));
    }
    let stay = alive(&builds);
    let grown = before
        .zip(memory())
        .map(|(before, now)| now.saturating_sub(before));
    println!("{stay} old builds stay, {grown:?} KiB more after 20 reloads");
    assert_eq!(stay, 0, "old builds stay in memory");
    if let Some(grown) = grown {
        assert!(grown < 10 * 1024, "{grown} KiB more after 20 reloads");
    }
    let ran = || {
        results(&dir, ID)
            .iter()
            .filter(|l| *l == "slow starts")
            .count()
    };
    assert_eq!(ran(), 0);

    // A command that runs during the reload ends in its build, which goes with it.
    let build = watch();
    let id = child(ID).unwrap().id;
    let command = std::thread::spawn(move || run_command(id, 1, ID, &[]));
    run_until(|| ran() == 1);
    reload();
    assert_eq!(command.join().unwrap(), 1);
    assert_eq!(build.strong_count(), 0);

    // Its file is gone: so is the guest.
    let build = watch();
    std::fs::remove_file(file).unwrap();
    assert_eq!(wasm_command(4, &[("plugin", ID)]), 1);
    run_until(|| child(ID).unwrap().removed);
    assert_eq!(build.strong_count(), 0);
    common::stop();
}
