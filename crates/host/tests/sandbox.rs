//! The sandbox suite: hostile guests (endless loop, memory bomb, stack overflow, forged
//! handles, files outside `/data`, an ungranted function, a dangerous capability without a
//! grant, a trap in the middle of an event, a corrupted event record, a crash in `load`), a
//! reload while tasks are queued, short and long (inline and list) packed events, and a
//! per-owner guest across worlds. The server (the fake host) keeps running and
//! only the guest at fault turns red.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use common::{
    chat, child, click, global, host, install, logged, results, run_command, run_tasks,
    wasm_command, world,
};
use soulshale_abi::events::click_part;
use soulshale_abi::{hosting::child_state, status};

fn mode(dir: &std::path::Path, id: &str, mode: &str) {
    std::fs::create_dir_all(dir.join(id)).unwrap();
    std::fs::write(dir.join(id).join("mode"), mode).unwrap();
}

/// A component whose only module loops in its start function.
fn start_loop() -> Vec<u8> {
    use wasm_encoder::{
        BlockType, CodeSection, Component, Function, FunctionSection, InstanceSection, Instruction,
        Module, ModuleArg, ModuleSection, StartSection, TypeSection,
    };
    let mut types = TypeSection::new();
    types.ty().function([], []);
    let mut functions = FunctionSection::new();
    functions.function(0);
    let mut endless = Function::new([]);
    for i in [
        Instruction::Loop(BlockType::Empty),
        Instruction::Br(0),
        Instruction::End,
        Instruction::End,
    ] {
        endless.instruction(&i);
    }
    let mut code = CodeSection::new();
    code.function(&endless);
    let mut module = Module::new();
    module
        .section(&types)
        .section(&functions)
        .section(&StartSection { function_index: 0 })
        .section(&code);
    let mut instances = InstanceSection::new();
    instances.instantiate(0, [] as [(&str, ModuleArg); 0]);
    let mut component = Component::new();
    component
        .section(&ModuleSection(&module))
        .section(&instances);
    component.finish()
}

#[test]
fn hostile_guests_stay_in_their_sandbox() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("sandbox");
    std::fs::write(
        dir.join("permissions.toml"),
        "auto-grant = \"safe\"\n[grants]\n[limits.memory]\nmemory = 16\n[limits.loop]\ndeadline = 20\n[limits.sleep]\ndeadline = 20\n[limits.hoard]\ndeadline = 1000\n",
    )
    .unwrap();
    let ids = [
        "loop",
        "sleep",
        "memory",
        "stack",
        "handles",
        "files",
        "links",
        "denied",
        "event-trap",
        "tasks",
        "hoard",
        "panic-load",
    ];
    for id in ids {
        mode(&dir, id, id);
        install(&dir, &wasm, id, &[], |_| {});
    }
    // Corrupts the record it got (its own copy) and traps.
    mode(&dir, "corrupt", "corrupt");
    install(&dir, &wasm, "corrupt", &[], |_| {});
    // Loads after `event-trap` (plugins load by id), so its handler runs second: the SDK skips
    // cancelled events.
    mode(&dir, "veto", "event");
    install(&dir, &wasm, "veto", &[], |_| {});
    // Requests a dangerous capability nobody granted: it must not load.
    mode(&dir, "console", "denied");
    install(&dir, &wasm, "console", &["commands.console"], |_| {});
    // One instance per world.
    mode(&dir, "count", "count");
    install(&dir, &wasm, "count", &[], |m| {
        m.threading = soulshale_wasm_manifest::Threading::PerOwner;
    });

    // Loops in the start function of its module, before the layer calls any export.
    let build = dir.join("start-loop.build.wasm");
    std::fs::write(&build, start_loop()).unwrap();
    install(&dir, &build, "start-loop", &[], |_| {});
    std::fs::remove_file(&build).unwrap();

    common::start();

    // The lifecycle deadline ends an endless start function: the guest does not load.
    assert!(child("start-loop").is_none(), "it never started");
    assert!(logged("start-loop ran longer than its hard deadline"));

    // Refused before it runs, with the line to add.
    assert!(
        child("console").is_none(),
        "an ungranted dangerous capability refuses the load"
    );
    assert!(
        logged("console = [\"commands.console\"]"),
        "the log shows the line to add"
    );
    // A panic in `load` (a trap) refuses the guest and counts for the crash-loop rule.
    assert!(child("panic-load").is_none_or(|c| c.removed));
    assert!(dir.join(".cache/panic-load.crashes").exists());

    // Forged and released handles are refused by the layer; nothing reaches the host.
    let r = results(&dir, "handles");
    assert!(
        r.iter()
            .any(|l| l.starts_with("forged ") && l != "forged 0"),
        "{r:?}"
    );
    assert!(
        r.iter()
            .any(|l| l.starts_with("released ") && l != "released 0"),
        "{r:?}"
    );
    assert!(
        !host().calls.contains(&"items.count"),
        "a forged handle never reaches the host"
    );

    // Only its own folder exists.
    let r = results(&dir, "files");
    for line in ["etc false", "parent false", "own true"] {
        assert!(r.iter().any(|l| l == line), "{line}: {r:?}");
    }

    // A link out of its folder leads nowhere.
    let r = results(&dir, "links");
    assert!(r.iter().any(|l| l == "through false"), "{r:?}");

    // A function it does not request answers DENIED.
    let r = results(&dir, "denied");
    assert!(
        r.iter()
            .any(|l| l == &format!("console {}", status::DENIED)),
        "{r:?}"
    );

    // An event handler's change is written back; a trap in the middle leaves the event as it
    // was and turns only that guest red.
    let after = chat(world(0), "hi");
    let trap = child("event-trap").unwrap();
    let veto = child("veto").unwrap();
    let corrupt = child("corrupt").unwrap();
    assert!(
        after.contains(&(corrupt.id, false)),
        "a corrupted record leaves the event as it was: {after:?}"
    );
    assert_eq!(corrupt.state, child_state::DISABLED, "it trapped");
    // A short text travels in the parameters, a long one as a list: both arrive whole.
    let long = "x".repeat(300);
    assert!(chat(world(0), &long).contains(&(veto.id, true)));
    let r = results(&dir, "veto");
    for line in ["chat Alex 2", "chat Alex 300"] {
        assert!(r.iter().any(|l| l == line), "{line}: {r:?}");
    }
    // A number the server added to a released record: the guest reads and changes it, too.
    let (block, item) = (u64::from(click_part::BLOCK), u64::from(click_part::ITEM));
    assert_eq!(click(item), item | block);
    let r = results(&dir, "veto");
    assert!(r.iter().any(|l| l == "click item refused true"), "{r:?}");
    assert!(
        after.contains(&(trap.id, false)),
        "the trap left the event as it was: {after:?}"
    );
    assert!(
        after.contains(&(veto.id, true)),
        "`veto` cancels the chat: {after:?}"
    );
    assert_eq!(
        trap.state,
        child_state::DISABLED,
        "a trap disables the guest at once"
    );
    assert!(logged("event-trap crashed"));

    // Runaway code: the hard deadline stops an endless loop and a long wait, the limit a memory bomb, the
    // stack a recursion. Each only stops its own guest.
    let started = std::time::Instant::now();
    run_tasks(world(0));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(15),
        "a wait ends at the deadline"
    );
    for id in ["loop", "sleep", "memory", "stack"] {
        assert_eq!(
            child(id).unwrap().state,
            child_state::DISABLED,
            "{id} is stopped"
        );
        assert!(
            logged(&format!("{id} crashed")),
            "{id}: the crash is logged"
        );
    }
    // A wait that ends after the deadline fails at once, with the reason.
    assert!(logged("sleep ran longer than its hard deadline: it waits"));
    // What the server keeps for a guest has a limit.
    let r = results(&dir, "hoard");
    for line in ["chunks Some(4096)", "tasks true"] {
        assert!(r.iter().any(|l| l == line), "{line}: {r:?}");
    }
    // The chunks of an unloaded world do not count.
    host().unloaded.push((0, 1));
    assert_eq!(run_command(child("hoard").unwrap().id, 1, "again", &[]), 1);
    let r = results(&dir, "hoard");
    assert!(r.iter().any(|l| l == "again Some(4096)"), "{r:?}");
    // The layer removes the crashed guests in the next global phase.
    run_tasks(global());
    for id in ["loop", "sleep", "memory", "stack", "event-trap", "corrupt"] {
        assert!(child(id).unwrap().removed, "{id} is removed");
    }

    per_owner_reload_and_commands(&dir);

    common::stop();
    assert!(
        host().children.iter().all(|c| c.removed),
        "the layer removes every guest"
    );
}

/// A per-owner guest across worlds, a reload while a task is queued, and `/wasm`.
fn per_owner_reload_and_commands(dir: &std::path::Path) {
    // Per owner: an instance for each world, each replaying `load` and `enable`.
    run_tasks(world(0));
    run_tasks(world(1));
    let r = results(dir, "count");
    assert_eq!(r.iter().filter(|l| *l == "load count").count(), 3, "{r:?}");
    assert!(r.iter().filter(|l| *l == "tick").count() >= 3, "{r:?}");

    // Reload while a task is queued: the old build's task never runs, nothing leaks into the
    // new build, and the new build queues its own.
    let before = child("tasks").unwrap();
    assert_eq!(wasm_command(4, &[("plugin", "tasks")]), 1);
    run_tasks(global());
    assert!(child("tasks").unwrap().id != before.id, "a new child");
    assert!(
        host()
            .children
            .iter()
            .any(|c| c.id == before.id && c.removed)
    );
    let r = results(dir, "tasks");
    assert_eq!(r.iter().filter(|l| *l == "load tasks").count(), 2, "{r:?}");
    assert!(r.iter().any(|l| l == "disable tasks"), "{r:?}");
    assert!(!r.iter().any(|l| l == "a queued task ran"), "{r:?}");

    // The commands answer.
    assert_eq!(wasm_command(1, &[]), 1);
    assert_eq!(wasm_command(2, &[("plugin", "loop")]), 1);
    assert!(host().messages.iter().any(|m| m.contains("crashed")));
}
