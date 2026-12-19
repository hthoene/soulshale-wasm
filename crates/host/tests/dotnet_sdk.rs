//! The C# SDK: `sdk/dotnet/build.sh` builds the C# example into a component, which loads,
//! greets a player who joins and answers `/hello` like a Rust plugin. Needs the .NET 10 SDK;
//! skipped without it, unless `SOULSHALE_SDK_TESTS=require` (CI).

mod common;

#[test]
fn a_csharp_plugin_runs_as_a_component() {
    if !common::toolchain("dotnet", "--version") {
        return;
    }
    common::run_example(
        "sdk/dotnet/build.sh",
        "examples/hello-dotnet/HelloDotnet.csproj",
        "hello-dotnet",
        "C#",
    );
}
