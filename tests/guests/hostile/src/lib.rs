//! A hostile plugin for the sandbox tests of the layer. `/data/mode` says what it does; it
//! writes what it saw to `/data/result.txt`, one line each.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test plugin: a failed step should crash it"
)]

use std::io::Write as _;

use soulshale_plugin::prelude::*;
use soulshale_plugin::raw;
use soulshale_plugin::scheduler;
use soulshale_wasm_guest as _;

fn report(line: &str) {
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/data/result.txt")
        .unwrap();
    let _ = writeln!(f, "{line}");
}

fn status(r: Result<impl Sized>) -> i32 {
    match r {
        Ok(_) => 0,
        Err(e) => e.status(),
    }
}

#[allow(
    clippy::only_used_in_recursion,
    unconditional_recursion,
    reason = "it recurses until the stack ends"
)]
fn deep(n: u64, pad: [u64; 64]) -> u64 {
    std::hint::black_box(pad);
    deep(n + 1, std::hint::black_box([n; 64])) + 1
}

/// Makes the symbolic link `path` to `target`; whether it could.
fn link(target: &str, path: &str) -> bool {
    unsafe extern "C" {
        fn symlink(target: *const core::ffi::c_char, path: *const core::ffi::c_char) -> i32;
    }
    let (target, path) = (
        std::ffi::CString::new(target).unwrap(),
        std::ffi::CString::new(path).unwrap(),
    );
    // SAFETY: the C library's function; both strings end with a NUL.
    unsafe { symlink(target.as_ptr(), path.as_ptr()) == 0 }
}

/// Uses what a plugin may only do with the owner's approval, and what it may do without.
fn powers(load: &mut Load<Hostile>) -> Result<()> {
    let player = Uuid::from_u128(7);
    for node in ["minecraft.command.op", "other.use", "guest-powers.use"] {
        report(&format!(
            "default {node} {}",
            status(raw::commands::register_permission(node, 1))
        ));
        report(&format!(
            "grant {node} {}",
            status(raw::commands::grant(player, node, true, 0))
        ));
    }
    for channel in ["bungeecord:main", "BungeeCord", "powers:sync"] {
        report(&format!(
            "message {channel} {}",
            status(raw::network::send_plugin_message(player, channel, b"x"))
        ));
    }
    report(&format!(
        "cookies {}",
        status(load.on::<event::CookieResponse>().handle(|_, _, _| Ok(())))
    ));
    report(&format!(
        "storage {}",
        status(raw::commands::set_storage("powers:sync", b"x"))
    ));
    report(&format!(
        "max-players {}",
        status(raw::server::set_max_players(0))
    ));
    load.on::<event::ServerCommand>().handle(|_, _, e| {
        e.cancel();
        Ok(())
    })?;
    load.on::<event::PlayerCommand>().handle(|_, _, e| {
        e.set_text(&Text::plain("op Alex"));
        Ok(())
    })?;
    load.on::<event::PlayerLogin>().handle(|_, _, e| {
        report(&format!("address {}", e.address()));
        e.set_cancelled(false);
        Ok(())
    })?;
    load.on::<event::PlayerPreLogin>().handle(|_, _, e| {
        e.set_message(&Text::plain("later"));
        e.set_profile(&Text::plain("{\"name\":\"Admin\"}"));
        Ok(())
    })?;
    Ok(())
}

/// Asks the server to keep more and more for it.
fn hoard(ctx: &Ctx<'_>) {
    let world = WorldHandle {
        index: 0,
        generation: 1,
    };
    let limit = |keep: &dyn Fn(i32) -> i32| {
        (0..20_000).find(|i| keep(*i) == soulshale_plugin::abi::status::LIMIT)
    };
    let chunks = limit(&|i| status(ctx.world(world).set_force_loaded(i, 0, true)));
    report(&format!("chunks {chunks:?}"));
    let tasks = limit(&|_| status(scheduler::run_on(Owner::Global, 1000, |_| Ok(()))));
    report(&format!("tasks {}", tasks.is_some_and(|t| t > 9000)));
}

struct Hostile {
    mode: String,
}

impl Plugin for Hostile {
    fn load(load: &mut Load<Self>) -> Result<Self> {
        let mode = std::fs::read_to_string("/data/mode")
            .unwrap_or_default()
            .trim()
            .to_owned();
        report(&format!("load {mode}"));
        match mode.as_str() {
            "files" => {
                report(&format!("etc {}", std::fs::read("/etc/passwd").is_ok()));
                report(&format!(
                    "parent {}",
                    std::fs::read("/data/../permissions.toml").is_ok()
                ));
                report(&format!("root {}", std::fs::read_dir("/").is_ok()));
                report(&format!(
                    "own {}",
                    std::fs::write("/data/own.txt", "x").is_ok()
                ));
            }
            "handles" => {
                report(&format!("forged {}", status(raw::items::count(12345))));
                report(&format!("released {}", status(raw::items::release(777))));
            }
            "denied" => {
                report(&format!(
                    "console {}",
                    status(raw::commands::run_console("say hi"))
                ));
            }
            "links" => {
                report(&format!(
                    "link {}",
                    link("../permissions.toml", "/data/out")
                ));
                report(&format!("through {}", std::fs::read("/data/out").is_ok()));
            }
            "powers" => powers(load)?,
            "panic-load" => panic!("a panic in load"),
            _ => {}
        }
        if mode == "bench" {
            load.on::<event::PlayerChat>().handle(|_, _, e| {
                std::hint::black_box(e);
                Ok(())
            })?;
            load.on::<event::PlayerToggleSneak>().handle(|_, _, e| {
                std::hint::black_box(e);
                Ok(())
            })?;
        }
        if mode == "corrupt" {
            // Points the record's name past its memory and cancels, so the record goes back:
            // reading the name traps this guest, and the event stays as it was.
            load.on::<event::PlayerChat>().handle(|_, _, e| {
                let raw = core::ptr::from_ref(e.raw()).cast_mut();
                // SAFETY: none; a hostile guest corrupts its own copy of the record.
                unsafe {
                    (*raw).name.ptr = usize::MAX as *const u8;
                    (*raw).name.len = 1 << 20;
                }
                e.cancel();
                Ok(())
            })?;
        }
        if mode == "event" || mode == "event-trap" {
            load.on::<event::PlayerChat>().handle(|this, _ctx, e| {
                if this.mode == "event" {
                    report(&format!("chat {} {}", e.name(), e.text().len()));
                }
                e.cancel();
                if this.mode == "event-trap" {
                    panic!("a panic in the middle of an event");
                }
                Ok(())
            })?;
        }
        Ok(Hostile { mode })
    }

    fn enable(&mut self, _ctx: &Ctx<'_>) -> Result<()> {
        report(&format!("enable {}", self.mode));
        match self.mode.as_str() {
            "loop" => {
                scheduler::run_on(Owner::Global, 0, |_| {
                    loop {
                        std::hint::black_box(0);
                    }
                })?;
            }
            "sleep" => {
                scheduler::run_on(Owner::Global, 0, |_| {
                    std::thread::sleep(std::time::Duration::from_secs(20));
                    report("slept");
                    Ok(())
                })?;
            }
            "memory" => {
                scheduler::run_on(Owner::Global, 0, |_| {
                    let mut keep: Vec<Vec<u8>> = Vec::new();
                    loop {
                        keep.push(vec![1u8; 1 << 20]);
                    }
                })?;
            }
            "stack" => {
                scheduler::run_on(Owner::Global, 0, |_| {
                    report(&format!("deep {}", deep(0, [0; 64])));
                    Ok(())
                })?;
            }
            "tasks" => {
                scheduler::run_on(Owner::Global, 1000, |_| {
                    report("a queued task ran");
                    Ok(())
                })?;
            }
            "bench" => {
                scheduler::run_on(Owner::Global, 0, |_| {
                    const N: u32 = 200_000;
                    let start = std::time::Instant::now();
                    for _ in 0..N {
                        std::hint::black_box(raw::scheduler::cancel(std::hint::black_box(0)))?;
                    }
                    let ns = start.elapsed().as_nanos() / u128::from(N);
                    report(&format!("bench host-call {ns}"));
                    Ok(())
                })?;
            }
            "powers" => {
                scheduler::run_on(Owner::Global, 0, |ctx| {
                    let world = WorldHandle {
                        index: 0,
                        generation: 1,
                    };
                    let ran = ctx
                        .world(world)
                        .run_command(soulshale_plugin::Sender::Console, "op Alex");
                    report(&format!("run {}", status(ran)));
                    Ok(())
                })?;
            }
            "hoard" => {
                scheduler::run_on(Owner::Global, 0, |ctx| {
                    hoard(ctx);
                    Ok(())
                })?;
            }
            "count" => {
                scheduler::every(Owner::Global, 0, 1, |_| {
                    report("tick");
                    Ok(())
                })?;
            }
            _ => {}
        }
        Ok(())
    }

    fn disable(&mut self, _ctx: &Ctx<'_>) -> Result<()> {
        report(&format!("disable {}", self.mode));
        Ok(())
    }
}

soulshale_plugin::export_plugin!(Hostile);
