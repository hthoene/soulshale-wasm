# soulshale-wasm

The WebAssembly plugin layer of Soulshale: a native plugin (`wasm`) that runs plugins built as
WebAssembly components with [wasmtime](https://wasmtime.dev), each sandboxed, with the same
plugin API as native plugins. See [docs/wasm-plugins.md](docs/wasm-plugins.md).

**Writing a plugin in Rust?** One project builds as a native plugin and as a WebAssembly plugin:

```sh
cargo install --locked --git https://github.com/hthoene/soulshale-wasm soulshale-wasm-pack
soulshale-wasm new my-plugin
cd my-plugin
soulshale-wasm build        # dist/my-plugin.soul and dist/my-plugin.wasm
```

Step by step, also for existing plugins:
[docs/wasm-plugins.md](docs/wasm-plugins.md#rust).

**Building a plugin with an AI agent?** Start with
[Building plugins with an AI agent](https://github.com/hthoene/soulshale/blob/dev/docs/plugins-agents.md):
how plugins reach the game, where to look things up, rules with examples, recipes and an
`AGENTS.md` template for plugin repositories.

## Layout

| Path | What it is |
|---|---|
| `crates/gen` | `soulshale-wasm-gen`: generates the WIT, the host glue, the guest adapter, the capability table, the tests' fake host and the Go, C# and Java SDKs' generated code from the plugin ABI's definition (`soulshale-abi`) |
| `wit/` | The generated WIT packages guests build against (checked in; `--check` in CI) |
| `crates/host` | `soulshale-wasm`: the layer (wasmtime, permissions, deadlines, domains, `/wasm`) |
| `crates/guest` | `soulshale-wasm-guest`: the guest adapter, the plugin ABI's host inside a component |
| `crates/manifest` | The manifest in the component and the capabilities |
| `crates/pack` | The tool `soulshale-wasm`: `new` and `build` (one Rust project as native and WebAssembly plugin), `versions`, `pack`, `inspect`, `componentize-java` (TeaVM's module to a component) |
| `sdk/c` | The C/C++ SDK (`build.sh`, with wasi-sdk) |
| `sdk/go` | The Go SDK (`build.sh`, with componentize-go; bindings from `bindings.sh`) |
| `sdk/dotnet` | The C# SDK (`Soulshale.props`, `build.sh`, with componentize-dotnet) |
| `sdk/java` | The Java SDK (`soulshale.gradle`, `build.sh`, with TeaVM; bindings generated into `src/generated`) |
| `examples/` | `hello` (Rust, native and WebAssembly; `soulshale-wasm new` starts from it), `hello-c` (C), `hello-go` (Go), `hello-dotnet` (C#), `hello-java` (Java), `conformance` (every function of the ABI) |
| `tests/guests/hostile` | The hostile guest of the sandbox suite |
| `package/` | The layer's `plugin.toml` |

Everything generated comes from one model of the ABI, so the WIT, the glue, the adapter and
the SDKs' generated code cannot disagree. A new ABI minor: update the `soulshale-abi` pin, run
`cargo run -p soulshale-wasm-gen -- wit` and `sdk/go/bindings.sh`, build.

## Building

```sh
cargo build --release -p soulshale-wasm          # the layer: target/release/libsoulshale_wasm.so
scripts/package.sh                               # the layer package: build/dist/plugins/wasm/
cargo run -p soulshale-wasm-pack -- build examples/hello   # examples/hello/dist/
```

## Releases

Soulshale installs the layer by itself when `plugins/wasm/` holds WebAssembly plugins: it pins
a release of this repository per Soulshale version. A tag `v<version>` (the version of
`package/plugin.toml` and `Cargo.toml`) makes `.github/workflows/release.yml` build
`wasm-<version>-<target>.tar.gz` for Linux (x86_64, aarch64), Windows (x86_64) and macOS
(aarch64, x86_64) and publish them with `SHA256SUMS`, build provenance attestations and a
Sigstore signature; a manual run of the workflow is a dry run. Soulshale then pins it with
`scripts/release/pin-layer.sh wasm <version>`.

`.github/workflows/release-if-changed.yml` releases only when the code changed since the newest
tag and CI of main is green: it sets the version (input `version`, default the next patch
version) on main, pushes the tag and publishes it through `release.yml`. Run it by hand under
Actions > "release if changed" > Run workflow on main. The Soulshale release train runs it when it
cuts a server release whose sources contain the layer's `soulshale-*` revision, and pins the
result.

## Checks

```sh
scripts/quick-check.sh   # formatting, clippy (native and wasm32-wasip2)
scripts/check.sh         # everything CI runs: the quick checks, the WIT check, all tests
```

The tests run the layer against a generated fake host: the conformance plugin calls every
function of every interface through WebAssembly; the sandbox suite runs hostile guests; a new
project of `soulshale-wasm new` is built and loaded as a native and as a WebAssembly plugin; the
C SDK test runs when `WASI_SDK_PATH` points to wasi-sdk, the Go, C# and Java SDK tests when
componentize-go and Go, the .NET 10 SDK, or a JDK and Gradle are installed
(`SOULSHALE_SDK_TESTS=require` fails without them). The benchmark of the crossing costs:
`cargo test --release -p soulshale-wasm --test bench -- --ignored --nocapture`
(`SOULSHALE_WASM_GUESTS=<folder>` runs it with prebuilt guests).

## Licence

Licensed under the [Apache License, Version 2.0](LICENSE); see [NOTICE](NOTICE).
