# Agent guide

This repository is the WebAssembly plugin layer of Soulshale and its SDKs (Rust, C, Go, C#,
Java). See the [README](README.md) for the layout, building and checks
(`scripts/quick-check.sh`, `scripts/check.sh`), and [docs/wasm-plugins.md](docs/wasm-plugins.md)
for operators and plugin authors. Write code, comments and documentation in English.

## Helping someone build a WebAssembly plugin

Read [Building plugins with an AI agent](https://github.com/hthoene/soulshale/blob/dev/docs/plugins-agents.md)
first and suggest copying its
[AGENTS.md template](https://github.com/hthoene/soulshale/blob/dev/docs/plugin-agents-template.md)
into the plugin's repository. For WebAssembly in particular:

- Request only the capabilities the plugin uses (`permissions` in `wasm-plugin.toml`); a
  dangerous one needs the operator's grant. `soulshale-wasm inspect` shows what a component
  requests.
- A plugin has no threads, no network and only its own folder (`/data`), besides those of other
  plugins it may read with `files.read.<folder>`; callbacks on a world thread warn after 5 ms and
  stop the plugin after 50 ms. Keep handlers short.
- Offering a function to other plugins: decide for each one whether it is open (gives the caller no
  power, such as asking for a price) or restricted (everything else, such as giving money; when in
  doubt, this one). A WebAssembly plugin calls a restricted one only after the owner ran `/wasm grant
  <id> plugins.call.<plugin>`, or `plugins.call.<plugin>:<name>` for one of its APIs. Never repeat a
  call that ended with `UNCLEAR`: it may have run. A call back into a WebAssembly plugin that is in a
  call always ends with `BUSY`: send the data along or use a later call.
  See [Offer and call functions](docs/wasm-plugins.md#offer-and-call-functions).
- Offer what an owner may want to use or change as tools for AI agents, in an API `<plugin id>:tools`.
  The owner need not approve it; a `permissions` list of the plugin's own must name `interop`.
  See [Functions for AI agents](docs/wasm-plugins.md#functions-for-ai-agents).
- Use `threading = "per-owner"` for frequent events; each world then has its own instance.
- Let a background task return instead of sleeping in it: while it runs, the plugin's own events are
  cancelled, come later or make the server wait (`docs/wasm-plugins.md#while-a-background-task-runs`).
- Look up profiles and skins with `begin_lookup_profile` (Rust: `OfflinePlayer::begin_lookup`), never
  with `lookup_profile`: that one waits for Mojang, and when a player leaves meanwhile the whole server
  can wait for the plugin.
- Rust plugins: `soulshale-wasm new` creates a project, `soulshale-wasm build` builds it as a
  native and as a WebAssembly plugin and lists what WebAssembly plugins do not have.
  `soulshale-wasm versions` prints the `soulshale-plugin` and `soulshale-wasm-guest` that belong
  together; never change one alone. When a library (such as SoulKit) brings both, do not add these
  lines: a plugin with two SDKs or two guest adapters is refused.

## Changing this repository

Everything generated (WIT, host glue, guest adapter, capabilities, SDK bindings) comes from the
plugin ABI's definition in `soulshale-abi`: change the generator (`crates/gen`), not its output,
and run `cargo run -p soulshale-wasm-gen`.

Released shapes never change: `crates/gen/src/released.txt` lists them, the generator only adds to
it. A field the ABI adds to a released record gets functions of its own (`crates/gen/src/later.rs`);
other new data for guests goes into a new function or a new record.
