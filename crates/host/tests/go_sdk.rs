//! The Go SDK: `sdk/go/build.sh` builds the Go example into a component, which loads, greets a
//! player who joins and answers `/hello` like a Rust plugin. Needs componentize-go and Go;
//! skipped without them, unless `SOULSHALE_SDK_TESTS=require` (CI).

mod common;

#[test]
fn a_go_plugin_runs_as_a_component() {
    if !common::toolchain("componentize-go", "--version") || !common::toolchain("go", "version") {
        return;
    }
    common::run_example("sdk/go/build.sh", "examples/hello-go", "hello-go", "Go");
}
