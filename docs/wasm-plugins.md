# WebAssembly plugins

Soulshale runs plugins built as **WebAssembly components** next to native ones. The
`wasm` layer runs each of them in a sandbox of its own:

- it reaches only the plugin functions its capabilities grant, and only its own folder;
- a crash, an endless loop or a memory bomb stops only that plugin, never the server;
- the server lists it in `/plugins`, measures its time and removes what it registered when it
  is removed, as for a native plugin;
- one `.wasm` file runs on every platform the server runs on.

The plugin API is the same as for native plugins: the Rust SDK and the C header work
unchanged. Native plugins stay the fastest path; WebAssembly costs a little on every crossing
(see *Performance*).

## For server operators

### Installing

1. Put the `wasm` package (its `plugin.toml` and the library) into `plugins/wasm/`.
2. Put WebAssembly plugins (`*.wasm`) into the same folder, `plugins/wasm/`.
3. Start the server. The layer writes `plugins/wasm/permissions.toml` on its first start.

```
plugins/wasm/
  plugin.toml, libsoulshale_wasm.so   the layer
  permissions.toml                     what each plugin may do
  my-plugin.wasm                       a plugin
  my-plugin/                           its own folder (its config.toml and files)
  .cache/                              compiled code (safe to delete)
```

The layer compiles each plugin once and keeps the result in `.cache/`, so later starts load
them at once.

### Permissions

Every plugin says which **capabilities** it needs. The layer checks them before it loads the
plugin:

- **Safe** capabilities (reading and changing the game, events, commands, tasks, its own
  folder) are granted by default (`auto-grant = "safe"`).
- **Dangerous** ones are never granted on their own: running console commands
  (`commands.console`), raw packets (`network.packets`), the login (`network.login`),
  restarting the server (`server.restart`), the whitelist and bans (`server.access`),
  registries (`data.registries`), kicking (`players.kick`), transfers (`players.transfer`),
  player profiles (`players.profile`) and loading worlds (`worlds.manage`).

When a plugin asks for a dangerous capability you have not granted, it does not load. The
console shows the exact line to add:

```toml
[grants]
my-plugin = ["commands.console"]
```

or grant it in game with `/wasm grant my-plugin commands.console` (the plugin reloads).
Set `auto-grant = "none"` to grant nothing that `[grants]` does not list.

A plugin cannot call a function its capabilities do not cover: the call answers `DENIED`.

### Limits

Each plugin gets 64 MiB of memory unless it asks for more. A callback on a world thread
warns once after 5 ms and stops the plugin after 50 ms; `load`, `enable` and global tasks get
1 s and 10 s. Change them per plugin in `permissions.toml`:

```toml
max-memory = 1024        # MiB, the most any plugin gets
max-deadline = 1000      # ms, the longest hard deadline any plugin gets

[limits.my-plugin]
memory = 128             # MiB
deadline = 100           # ms: stops the plugin
soft-deadline = 10       # ms: a warning, once
```

### When a plugin crashes

A crash (a panic, an endless loop past its deadline, running out of memory, a stack overflow)
stops only that plugin. It is disabled at once, removed in the next tick, and what it still
held is released (item stacks are logged with their contents). `/plugins` and `/wasm list`
show it as crashed. `/wasm reload <id>` starts it again. A plugin that crashed while starting
at the last two starts is skipped once.

### `/wasm`

| Command | What it does |
|---|---|
| `/wasm` or `/wasm list` | The plugins, coloured by state; click one for details |
| `/wasm info <id>` | Its state, memory, deadlines, calls, time and capabilities |
| `/wasm reload [<id>]` | Loads a plugin again from its file (keeping its state if it supports that); without an id: every plugin and every new file |
| `/wasm disable <id>` | Pauses a plugin: its handlers, tasks and commands are skipped |
| `/wasm enable <id>` | Resumes it |
| `/wasm grant <id> <capability>` | Grants a capability and reloads the plugin |

The commands need permission level 3.

## For plugin authors

### Rust

Write the plugin as usual with `soulshale-plugin`, add the guest adapter and build for
`wasm32-wasip2`:

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
soulshale-plugin = "…"
soulshale-wasm-guest = "…"
```

```rust
use soulshale_plugin::prelude::*;
use soulshale_wasm_guest as _; // the plugin API inside the component
```

```sh
rustup target add wasm32-wasip2
cargo build --release --target wasm32-wasip2
soulshale-wasm pack target/wasm32-wasip2/release/my_plugin.wasm --manifest wasm-plugin.toml
```

### C and C++

Use `soulshale.h` as for a native plugin. `sdk/c/build.sh` builds the SDK and compiles your
sources with [wasi-sdk](https://github.com/WebAssembly/wasi-sdk):

```sh
WASI_SDK_PATH=/opt/wasi-sdk sdk/c/build.sh my_plugin.c my-plugin.wasm
soulshale-wasm pack my-plugin.wasm --manifest wasm-plugin.toml
```

### The manifest

`soulshale-wasm pack` writes the manifest into the component and prints the capabilities it
requests. Without a `permissions` list it requests every safe capability of the interfaces
the plugin uses, and its folder.

```toml
id = "my-plugin"          # a-z, 0-9, _ and -
name = "My Plugin"
version = "1.0.0"
authors = ["You"]
description = "What it does."
website = "https://example.org"
permissions = ["players.read", "players.write", "events", "storage"]
memory = 128              # MiB it needs (optional)
deadline = 100            # ms, the hard deadline of its tick callbacks (optional)
threading = "per-owner"   # optional, see below
```

`soulshale-wasm inspect my-plugin.wasm` shows the manifest and the imports of a component.

### What differs from a native plugin

- **Files:** the plugin sees only its own folder, as `/data`. `lifecycle.data_dir` answers
  `/data`. There is no network.
- **Contexts** are valid only in the callback that received them; using one later answers
  `WRONG_PHASE`.
- **Handles** (item stacks, containers, chunk captures) are numbers of this plugin: a handle
  it did not get, or one it released, answers `NOT_FOUND`.
- **Not available:** native service tables (`provide_service`, `find_service`; the standard
  contracts of `soulshale.services` work), world generation providers, the permission
  provider, structure transformers and plugin hosting. They answer `UNSUPPORTED`.
- **Re-entry:** while the plugin runs on a thread, a callback of it on the same thread (an
  event it causes itself) is skipped.
- **Threads:** a plugin has no threads of its own. Its calls run one at a time, in every
  world. With `threading = "per-owner"`, it gets one instance per world (and one for the
  server), which run in parallel. Each instance runs `load` and `enable` once. Registrations
  are made by the first; the others see the same results. Keep state that worlds share
  outside the plugin (files, the server's data).

### Writing an SDK for another language

Guests build against the WIT in `wit/`. Three things are not plain WIT:

- A callback answers a status code (`s32`, 0 for OK); on a failure the layer calls
  `last-error` for the reason.
- A handler that changed its event record passes the record to its `changed-…` function of
  `event-changes` before it returns.
- Event records with strings, bytes or lists arrive **packed**, as one `list<u8>`: the fields
  in order, little-endian; numbers as their WIT type, `bool` as one byte, handles as `u64`,
  out slots as `u32`; strings and bytes as a `u32` length and the bytes; lists as a `u32`
  count and the elements; records as their fields. The record's `size` field is not sent.
  A block of at most 104 bytes comes through `on-packed-inline` instead, as the first `len`
  bytes of 13 little-endian `u64` parameters (no allocation in the guest); `head` holds the
  callback index and the record's number (its place among the `on-…-event` functions).

### Performance

A call from a plugin into the server costs a few tens of nanoseconds more than a native
call. Delivering an event to a plugin costs a few hundred nanoseconds, more for each string
or list in it. Events reach a plugin only when it subscribed to them, so a plugin pays only
for what it listens to. Code inside the plugin runs at about 60 to 80 percent of native
speed.
