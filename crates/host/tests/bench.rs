//! The cost of crossing into and out of a guest, against the budget of the design: a host
//! call with scalar arguments (≤ 60 ns) and an event dispatch of a typical record (≤ 150 ns),
//! each minus the same call made natively. Not in CI:
//! `cargo test --release -p soulshale-wasm --test bench -- --ignored --nocapture`.

#![allow(
    unsafe_code,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a benchmark through the C ABI"
)]

mod common;

use std::time::Instant;

use common::{global, host, install, results, run_tasks, world};
use soulshale_abi::events::{PlayerTextEvent, PlayerToggleEvent, event};
use soulshale_abi::{Ctx, EventHeader, Status, Str, Uuid, status};

const N: u32 = 200_000;

unsafe extern "C" fn native_handler(
    _: *mut core::ffi::c_void,
    _: Ctx,
    e: *mut EventHeader,
) -> Status {
    std::hint::black_box(e);
    status::OK
}

fn record() -> PlayerTextEvent {
    PlayerTextEvent {
        header: EventHeader {
            size: soulshale_abi::size_of::<PlayerTextEvent>(),
            kind: event::PLAYER_CHAT,
            cancelled: 0,
        },
        player: Uuid::from_u128(7),
        name: Str::new("Alex"),
        text: Str::new("hello there"),
        text_out: core::ptr::null(),
        recipients: soulshale_abi::Items::EMPTY,
        receives: soulshale_abi::ItemsMut {
            ptr: core::ptr::null_mut(),
            len: 0,
        },
        renderer_out: core::ptr::null(),
        signature: soulshale_abi::Bytes::EMPTY,
        timestamp: 0,
        salt: 0,
        unlogged: 0,
        pieces_out: core::ptr::null(),
        beside: 0,
    }
}

fn toggle() -> PlayerToggleEvent {
    PlayerToggleEvent {
        header: EventHeader {
            size: soulshale_abi::size_of::<PlayerToggleEvent>(),
            kind: event::PLAYER_TOGGLE_SNEAK,
            cancelled: 0,
        },
        player: Uuid::from_u128(7),
        on: 1,
    }
}

fn per_call(f: impl Fn()) -> f64 {
    for _ in 0..N / 10 {
        f();
    }
    let start = Instant::now();
    for _ in 0..N {
        f();
    }
    start.elapsed().as_nanos() as f64 / f64::from(N)
}

#[test]
#[ignore = "a benchmark"]
fn crossing_costs() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("bench");
    std::fs::create_dir_all(dir.join("bench")).unwrap();
    std::fs::write(dir.join("bench/mode"), "bench").unwrap();
    install(&dir, &wasm, "bench", &[], |_| {});
    common::start();

    // Guest → host: measured inside the guest, minus the native call of the same function.
    run_tasks(global());
    let line = results(&dir, "bench")
        .into_iter()
        .find(|l| l.starts_with("bench host-call "))
        .expect("the guest measured");
    let guest: f64 = line.rsplit(' ').next().unwrap().parse().unwrap();
    // SAFETY: the fake host's table.
    let native = per_call(|| {
        std::hint::black_box(unsafe {
            (common::SCHEDULER.cancel)(common::LAYER, std::hint::black_box(0))
        });
    });

    // Host → guest: one handler of a chat event (two strings, a UUID), minus a native one.
    let sub = |kind| {
        host()
            .subs
            .iter()
            .find(|s| s.spec.kind == kind)
            .copied()
            .unwrap()
    };
    let (sub, sneak) = (sub(event::PLAYER_CHAT), sub(event::PLAYER_TOGGLE_SNEAK));
    let ctx = world(0);
    let scalar = per_call(|| {
        let mut e = toggle();
        // SAFETY: the guest's handler through the layer; the record lives for the call.
        std::hint::black_box(unsafe { (sneak.spec.run)(sneak.spec.user, ctx, &raw mut e.header) });
    });
    let dispatch = per_call(|| {
        let mut e = record();
        // SAFETY: the guest's handler through the layer; the record lives for the call.
        std::hint::black_box(unsafe { (sub.spec.run)(sub.spec.user, ctx, &raw mut e.header) });
    });
    let long_text =
        "a message of a player that is longer than the parameters hold, so it goes as a list";
    let long = per_call(|| {
        let mut e = record();
        e.text = Str::new(long_text);
        // SAFETY: the guest's handler through the layer; the record lives for the call.
        std::hint::black_box(unsafe { (sub.spec.run)(sub.spec.user, ctx, &raw mut e.header) });
    });
    let base = per_call(|| {
        let mut e = record();
        // SAFETY: a native handler.
        std::hint::black_box(unsafe {
            native_handler(core::ptr::null_mut(), ctx, &raw mut e.header)
        });
    });
    println!(
        "guest -> host call: {:.0} ns ({guest:.0} ns in the guest, {native:.0} ns the native call); budget 60 ns",
        guest - native
    );
    println!(
        "host -> guest event without strings (sneak): {:.0} ns ({scalar:.0} ns through the layer); budget 150 ns",
        scalar - base
    );
    println!(
        "host -> guest event with two strings (chat): {:.0} ns ({dispatch:.0} ns through the layer, {base:.0} ns natively); budget 150 ns",
        dispatch - base
    );
    println!(
        "host -> guest event with a long string (chat, {} bytes, list): {:.0} ns",
        long_text.len(),
        long - base
    );
    common::stop();
}
