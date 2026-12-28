//! Functions plugins offer each other, between two guests in a real plugin host: who may call
//! what, what a grant changes while they run, and what a caller learns when a call did not run or
//! ended in the middle.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use std::sync::Mutex;
use std::time::Duration;

use soulshale_plugin_host::{Arg, ArgValue, NoWorlds, PluginHost, Sender, Settings};

/// What the server and its plugins log.
struct Log(Mutex<Vec<String>>);

static LOG: Log = Log(Mutex::new(Vec::new()));

impl log::Log for Log {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        let line = record.args().to_string();
        eprintln!("{line}");
        self.0.lock().unwrap().push(line);
    }

    fn flush(&self) {}
}

fn lines(with: &str) -> usize {
    let log = LOG.0.lock().unwrap();
    log.iter().filter(|l| l.contains(with)).count()
}

/// Runs a command of literals and words as the console.
fn run(host: &PluginHost, line: &str) {
    let trees = host.command_trees();
    let mut words = line.split(' ');
    let root = words.next().unwrap();
    let tree = trees.iter().find(|t| t.root.name == root).expect(root);
    let (mut node, mut args) = (&tree.root, Vec::new());
    for word in words {
        let next = node.children.iter().find(|n| n.name == word);
        node = next.unwrap_or_else(|| {
            let argument = &node.children[0];
            args.push(Arg {
                name: argument.name.clone(),
                value: ArgValue::Text(word.to_owned()),
            });
            argument
        });
    }
    let command = node.executes.expect("it can be run");
    let done = host.execute_command(command, &Sender::default(), line, &args, None);
    assert!(done.result().is_some(), "/{line}");
}

fn tick(host: &PluginHost, ticks: std::ops::Range<u64>) {
    for tick in ticks {
        host.run_global_tasks(tick, &mut NoWorlds);
    }
}

#[test]
fn guests_call_each_other() {
    let dir = common::fresh("calls");
    let plugins = dir.join("plugins");
    common::install_layer(&plugins);
    let wasm = plugins.join("wasm");
    let guest = common::build_guests(&["soulshale-wasm-test-calls"]).remove(0);
    for id in ["shop", "menu"] {
        common::install(&wasm, &guest, id, &[], |_| {});
        std::fs::create_dir_all(wasm.join(id)).unwrap();
        std::fs::write(wasm.join(id).join("mode"), id).unwrap();
    }
    log::set_logger(&LOG).unwrap();
    log::set_max_level(log::LevelFilter::Info);
    let host = PluginHost::load(
        &plugins,
        Settings {
            enabled: true,
            skip_crashed: false,
            data_version: 1,
            ..Settings::default()
        },
    );
    host.enable_all(&mut NoWorlds);
    assert_eq!(lines("/wasm grant"), 0, "nothing asks for a grant yet");
    // The shop calls the menu in its own `enable`.
    assert_eq!(lines("0 ping: Fields"), 1);
    // The menu's task answers in one tick, the reply comes in a later one.
    tick(&host, 0..4);
    assert_eq!(lines("0 later ping: Fields"), 1);

    run(&host, "ask price");
    assert_eq!(lines("1 price: "), 1);
    assert_eq!(lines("Text(\"menu\")"), 1, "the shop learns who calls");
    // The menu is in the call that waits for the shop.
    run(&host, "ask back");
    assert_eq!(lines("Text(\"Busy\")"), 1);

    // Restricted: the console names the command once, and it works at once, without a reload.
    // The right for one API opens only that one.
    run(&host, "ask till");
    assert_eq!(lines("3 till: Denied"), 1);
    assert_eq!(lines("/wasm grant menu plugins.call.shop:till"), 1);
    run(&host, "wasm grant menu plugins.call.shop:till");
    run(&host, "ask till");
    assert_eq!(lines("Int(7)"), 1);
    run(&host, "ask give");
    run(&host, "ask give");
    assert_eq!(lines("5 give: Denied") + lines("6 give: Denied"), 2);
    let asks = |l: &&String| l.ends_with("/wasm grant menu plugins.call.shop");
    assert_eq!(LOG.0.lock().unwrap().iter().filter(asks).count(), 1);
    run(&host, "wasm grant menu plugins.call.shop");
    tick(&host, 4..6);
    run(&host, "ask give");
    assert_eq!(lines("7 give: "), 1, "the menu went on running");
    assert_eq!(lines("Int(5)"), 1, "it ran once");

    run(&host, "later slow");
    assert_eq!(lines("8 slow: "), 0, "the answer comes later");
    tick(&host, 6..13);
    assert_eq!(lines("8 slow: "), 1);

    // It fails in the middle: what it did is not known, and it does not run again.
    run(&host, "ask crash");
    assert_eq!(lines("9 crash: Unclear"), 1);
    assert_eq!(lines("shop crashed and is disabled"), 1);
    tick(&host, 13..15);
    run(&host, "ask price");
    assert_eq!(lines("10 price: NotFound") + lines("10 price: Disabled"), 1);

    // Loaded again, it answers again; the crashed build's child is not asked for.
    let enabled = lines("shop 1.0.0 is enabled");
    run(&host, "wasm reload shop");
    let mut now = 15;
    while lines("shop 1.0.0 is enabled") == enabled {
        assert!(now < 1000, "the shop did not come back");
        tick(&host, now..now + 1);
        now += 1;
        std::thread::sleep(Duration::from_millis(20));
    }
    run(&host, "ask price");
    assert_eq!(lines("Text(\"menu\")"), 2, "the new shop answers");
    assert_eq!(lines("did not take its capabilities"), 0);
    host.disable_all(&mut NoWorlds);
    let _ = std::fs::remove_dir_all(&dir);
}
