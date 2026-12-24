# {{name}}

A plugin for [Soulshale](https://github.com/hthoene/soulshale): it greets players who join and
adds the command `/hello`.

## Build

You need [Rust](https://rustup.rs), [git](https://git-scm.com) and the build tool:

```sh
cargo install --locked --git https://github.com/hthoene/soulshale-wasm soulshale-wasm-pack
```

Then run this in the project's folder:

```sh
soulshale-wasm build
```

| File | What it is | Copy it into |
|---|---|---|
| `dist/{{id}}.soul` | The native plugin, for the system you build on | `plugins/` |
| `dist/{{id}}.wasm` | The WebAssembly plugin, for every system | `plugins/wasm/` |

Install **one** of the two on a server, not both, and restart it.

On GitHub, `.github/workflows/build.yml` builds the same two files on every push, there with a
`.soul` that runs on Linux, Windows and macOS. Open the run under **Actions** and download
**plugin**.

## Where things are

| File | What is in it |
|---|---|
| `src/lib.rs` | The code |
| `plugin.toml` | The plugin's id, name, version, authors and description |
| `config.toml` | The default settings |
| `lang/` | The texts, one file per language |
| `Cargo.toml` | The dependencies |

## Functions for other plugins

`src/lib.rs` offers two functions that other plugins can call. Each one is **open** or
**restricted**:

- **Open:** every plugin may call it. Only for what gives the caller no power, such as asking for a
  price.
- **Restricted:** a WebAssembly plugin may call it only after the owner of the server allowed it.
  For everything else, such as giving money. Not sure? Take this one.

More: [Functions other plugins call](https://github.com/hthoene/soulshale/blob/dev/docs/plugins-calls.md)

## How to go on

[Plugin development](https://github.com/hthoene/soulshale/blob/dev/docs/plugins.md)
and [WebAssembly plugins](https://github.com/hthoene/soulshale-wasm/blob/main/docs/wasm-plugins.md#for-plugin-authors).
Working with an AI agent? Give it the rules for plugins:

```sh
curl -o AGENTS.md https://raw.githubusercontent.com/hthoene/soulshale/dev/docs/plugin-agents-template.md
```
