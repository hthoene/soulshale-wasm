//! The Java SDK: `sdk/java/build.sh` builds the Java example with TeaVM into a component, which
//! loads, greets a player who joins and answers `/hello` like a Rust plugin. Needs a JDK and
//! Gradle; skipped without them, unless `SOULSHALE_SDK_TESTS=require` (CI).

mod common;

#[test]
fn a_java_plugin_runs_as_a_component() {
    if !common::toolchain("gradle", "--version") || !common::toolchain("java", "-version") {
        return;
    }
    common::run_example(
        "sdk/java/build.sh",
        "examples/hello-java",
        "hello-java",
        "Java",
    );
}
