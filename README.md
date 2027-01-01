# WebAssembly plugins for Soulshale

The layer that lets a [Soulshale](https://github.com/hthoene/soulshale) server run WebAssembly plugins. Each plugin
runs in its own sandbox. It can use only the functions you allow and only its own folder, and one `.wasm` file runs on
every system.

## Use a WebAssembly plugin

1. Put the `.wasm` file into `plugins/wasm/` of your server.
2. Restart the server. It downloads the matching version of this layer by itself.

**It works when** `/wasm` lists the plugin. If the plugin asks for more rights, `/wasm info <id>` shows them, and
`/wasm grant <id> <capability>` allows one. The commands need permission level 3.

Find plugins at [soulshale.org/plugins](https://soulshale.org/plugins). More:
[permissions, limits and commands](docs/wasm-plugins.md#for-server-operators).

## Write a plugin

One Rust project builds both a native and a WebAssembly plugin. You need [Rust](https://rustup.rs) and git.

```sh
cargo install --locked --git https://github.com/hthoene/soulshale-wasm --tag v0.1.10 soulshale-wasm-pack
soulshale-wasm new my-plugin
cd my-plugin
soulshale-wasm build
```

Copy `dist/my-plugin.wasm` into `plugins/wasm/` and restart the server. **It works when** the plugin greets you after
you join, and `/hello` answers.

To start from a library's own starter project, add `--template <folder or git address>`
([how it works](docs/wasm-plugins.md#start-from-a-template)).

| Language | Example | Guide |
|---|---|---|
| Rust | [hello](examples/hello) | [Rust](docs/wasm-plugins.md#rust) |
| C and C++ | [hello-c](examples/hello-c) | [C and C++](docs/wasm-plugins.md#c-and-c) |
| Go | [hello-go](examples/hello-go) | [Go](docs/wasm-plugins.md#go) |
| C# | [hello-dotnet](examples/hello-dotnet) | [C#](docs/wasm-plugins.md#c) |
| Java | [hello-java](examples/hello-java) | [Java](docs/wasm-plugins.md#java) |

**With an AI agent:** start with
[Building plugins with an AI agent](https://github.com/hthoene/soulshale/blob/dev/docs/plugins-agents.md).

## Good to know

- WebAssembly plugins use the same API as native plugins. Native plugins are a little faster, because every call
  between a WebAssembly plugin and the server costs some time. See
  [Performance](docs/wasm-plugins.md#performance).
- The `.wasm` file is the same for every system. The layer itself comes for Linux (x86_64, ARM64), Windows (x86_64)
  and macOS (Apple silicon, Intel).
- Questions: [Discord](https://discord.soulshale.org). Problems:
  [issues](https://github.com/hthoene/soulshale-wasm/issues).

## Work on the layer

<details>
<summary>Layout, building, releases and checks</summary>

### Layout

| Path | What it is |
|---|---|
| `crates/gen` | `soulshale-wasm-gen`: generates the WIT, the host glue, the guest adapter, the capability table, the tests' fake host and the Go, C# and Java SDKs' generated code from the plugin ABI's definition (`soulshale-abi`) |
| `crates/guest/wit/` | The generated WIT packages guests build against (checked in; `--check` in CI) |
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
the SDKs' generated code cannot disagree. A new ABI minor: set the commit and the version of the
server crates in `Cargo.toml`, run
`cargo run -p soulshale-wasm-gen` and `sdk/go/bindings.sh`, build.

### Building

```sh
cargo build --release -p soulshale-wasm          # the layer: target/release/libsoulshale_wasm.so
scripts/package.sh                               # the layer package: build/dist/plugins/wasm/
cargo run -p soulshale-wasm-pack -- build examples/hello   # examples/hello/dist/
```

### Releases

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

### Checks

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

</details>

## Licence

Licensed under the [Apache License, Version 2.0](LICENSE); see [NOTICE](NOTICE).
