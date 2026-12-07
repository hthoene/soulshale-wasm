//! The C SDK: `sdk/c/build.sh` compiles the C example into a component, which loads and runs
//! like a Rust one. Needs wasi-sdk (`WASI_SDK_PATH`); skipped without it.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use common::{child, install, logged};
use soulshale_abi::v2::hosting::child_state;

#[test]
fn a_c_plugin_runs_as_a_component() {
    let Some(sdk) = std::env::var_os("WASI_SDK_PATH") else {
        eprintln!("skipped: WASI_SDK_PATH is not set");
        return;
    };
    let dir = common::folder("c-sdk");
    let out = dir.join("hello-c.build.wasm");
    let status = std::process::Command::new(common::repo().join("sdk/c/build.sh"))
        .env("WASI_SDK_PATH", sdk)
        .arg(common::repo().join("examples/hello-c/hello.c"))
        .arg(&out)
        .status()
        .unwrap();
    assert!(status.success(), "the C example builds");
    install(&dir, &out, "hello-c", &[], |_| {});
    std::fs::remove_file(&out).unwrap();
    common::start();
    assert_eq!(
        child("hello-c").expect("it loads").state,
        child_state::ENABLED
    );
    assert!(logged("hello from C"));
    common::stop();
}
