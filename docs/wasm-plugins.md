# WebAssembly plugins

Soulshale runs plugins built as **WebAssembly components** next to native ones. The
`wasm` layer runs each of them in a sandbox of its own:

- it reaches only the plugin functions its capabilities grant, and only its own folder
  (and the folder of another plugin when you allow it);
- a crash, an endless loop or a memory bomb stops only that plugin, never the server;
- the server lists it in `/plugins`, measures its time and removes what it registered when it
  is removed, as for a native plugin;
- one `.wasm` file runs on every platform the server runs on.

The plugin API is the same as for native plugins: the Rust SDK and the C header work
unchanged, and plugins can also be written in Go, C# and Java, with bindings generated from the
same definition of the API. Native plugins stay the fastest path; WebAssembly costs a little on every
crossing (see *Performance*).

## For server operators

### Installing

1. Put WebAssembly plugins (`*.wasm`) into `plugins/wasm/`.
2. Start the server. It finds them and installs the layer into `plugins/wasm/` by itself: the
   release made for this Soulshale version, downloaded from this repository's GitHub releases
   and checked against the SHA-256 the server pins for it (as it does for Paper and Spigot
   plugins). The layer writes `plugins/wasm/permissions.toml` on its first start.

A layer older than the release made for the server is replaced by it at startup; the plugins,
`permissions.toml` and the plugins' folders stay. Settings in the server's `soulshale.toml`:

```toml
[plugins.wasm]
auto-setup = true    # false: no download; the log names the archive and its SHA-256
auto-update = true   # false: keep the installed layer (one you built or chose yourself)
```

Offline servers: download `wasm-<version>-<target>.tar.gz` of the release the log names, put
it into `plugins/` and start the server; it checks and unpacks it. To install a layer of your
own, run `scripts/package.sh` in this repository and copy `build/dist/plugins/wasm/` into the
server's `plugins/`.

```
plugins/wasm/
  plugin.toml, libsoulshale_wasm.so   the layer
  permissions.toml                     what each plugin may do
  my-plugin.wasm                       a plugin
  my-plugin/                           its own folder (its config.toml and files)
  .cache/                              compiled code (safe to delete)
```

The layer compiles each plugin once and keeps the result in `.cache/`, so later starts load
them at once. Compiled code runs as part of the server, so only the account the server runs as may
write that folder: the layer closes it for others (on Windows, administrators and the system keep
access). Code that others could have written is compiled again, and the console says so.

A plugin's id is in its manifest and can differ from the name of its file. `/wasm` takes the id, or
the name of the file without `.wasm`. The layer notes in `files.toml` which file has which id:
new versions of the file keep the id with its grants and its folder. Another file with that id does
not load until you run `/wasm approve <file>`.

### Permissions

Every plugin says which **capabilities** it needs. The layer checks them before it loads the
plugin:

- **Safe** capabilities (reading and changing the game, events, commands, tasks, its own
  folder) are granted by default (`auto-grant = "safe"`).
- **Dangerous** ones need your approval:

| Capability | What it allows |
|---|---|
| `commands.console` | Running console commands |
| `commands.run` | Running commands as the console, a player, an entity or a command block, changing a command somebody else runs, and writing commands into blocks, entities, items and structures (command blocks and their minecarts, signs that run a command) or advancements that run a function |
| `commands.watch` | Seeing the command lines that players, the console and command blocks run, and refusing them, in events and in raw packets |
| `commands.storage` | Writing the command storage (`/data ... storage`), which all data packs and plugins share |
| `commands.permissions` | Giving players, or everyone, permission nodes that are not the plugin's own |
| `network.packets` | Raw packets. Sending a player's packet that runs a command or gives the server one to run (a command line, its suggestions, a command block, an item with a command), or changing a packet to one, needs `commands.run` too. Packets with somebody else's command (a command line, its suggestions, a command block) arrive only with `commands.watch`, and lines of `/wasm` never. Changing a packet of the login, or sending one, needs `network.login`. Packets that kick or transfer a player, use cookies, go to the proxy or carry private messages need [more](#packets-that-need-more) |
| `network.login` | The login: holding it, changing the player's profile or, with `network.packets`, the packets of the login, letting in players the server refused |
| `network.http` | Answering HTTP and HTTPS requests on the game port |
| `network.proxy` | Messages to a BungeeCord or Velocity proxy |
| `server.restart` | Restarting the server and refusing a planned restart |
| `server.access` | Changing the whitelist, bans and operators with their levels, refusing a change of the whitelist, and the settings of `set_setting` (the whitelist, the idle timeout, the player limit, the default game mode) |
| `server.lists` | Reading the operators with their levels, the whitelist and the bans, with the names of players and **the banned IP addresses**, and hearing of every ban (`BAN_CHANGE`) and every operator (`OPERATOR_CHANGE`) that is added, changed or removed |
| `server.log` | Reading the lines of the console while they are written (`SERVER_LOG`), with whatever the server and other plugins print. Lines about issued commands need `commands.watch` too, lines with an IP address `players.addresses`; without them they are left out ([more](#the-lines-of-the-console)) |
| `server.settings` | The player limit, the maintenance mode, the spawn protection and the highest values of attributes (`set_attribute_max`), for the whole server until it stops |
| `server.jobs` | Starting or refusing backups and chunk pregeneration, and starting a lag measurement (`start_lag`), which times every entity while it runs |
| `services.provide` | Answering as the economy, the groups or the protection other plugins ask |
| `worlds.manage` | Creating, loading, unloading, copying and renaming worlds |
| `worlds.generator` | With `worlds.manage`: giving an existing world another generator (`REPLACE_GENERATOR`). From then on every new chunk of it comes from the new one |
| `worldgen.areas` | Generating chunks apart from a world and copying loaded ones to try features and structures on them. One call can take up to a second, and the chunks lie in the server's memory |
| `worlds.delete` | Deleting worlds with everything in them, for good |
| `backups.read` | Reading chunks and entities out of the server's backups, with everything players had built and stored there, but no other files, and asking which worlds a backup holds (`has_world`). Works only in a background task, elsewhere it answers `WRONG_OWNER`. A backup the plugin has open is not deleted by `backup.keep` |
| `trim.manage` | Removing chunks from a world and putting them back ([more](#what-differs-from-a-native-plugin)) |
| `trim.delete` | Removing chosen chunks from a world whatever they hold, also what players built. The plugin can put them back with `trim.manage` until their backup is deleted ([more](#what-differs-from-a-native-plugin)) |
| `data.packs` | Reloading the data packs, turning them on and off as `/reload` and `/datapack` do, and checking them. A check needs the memory for a second set of the game's data and lasts as long as a reload, with some packs as long as a start of the server; nobody waits for it |
| `data.registries` | Changing registries |
| `data.upgrade` | Converting chunks of older Minecraft versions (`upgrade_chunk`). One large chunk can keep the server waiting for up to 10 seconds and take 350 MiB of its memory |
| `players.kick`, `players.transfer` | Kicking players, sending them to another server |
| `players.profile` | Changing a player's profile |
| `players.addresses` | Reading players' IP addresses; without it they are empty |
| `players.cookies` | Reading and writing the cookies players' clients keep |
| `players.offline` | Reading, changing and replacing the saved data of players who are offline: their whole inventory, statistics and advancements |
| `players.storage` | Storing the player data in place of the server |
| `players.fake` | Placing players without a client |
| `plugins.list` | Reading the list of all plugins, also of those that do not run, with their files and why they failed |
| `plugins.call.<plugin>` | Calling the restricted functions of that one plugin, such as giving money in an economy ([below](#functions-of-other-plugins)) |
| `plugins.call.<plugin>:<name>` | Calling only those of its API with that name, such as `plugins.call.shop:read` |
| `files.read.<folder>` | Reading every file in the folder of one other plugin, with its passwords and keys ([below](#folders-of-other-plugins)) |

Every other function is safe: somebody looked at each one before it got there, and a function
that is new counts as dangerous until somebody has.

Without approval a plugin may still set defaults and grants for its own permission nodes, those
that start with its id: `my-plugin.use` or `myplugin.use` for the id `my-plugin`. Nodes of the
server (`minecraft.…`, `bukkit.…`, `soulshale.…`) and of other installed plugins stay closed to
it, even with `commands.permissions`.

A command for operators that owners can also give to other players: register its node with
`PermissionDefault::Level(3)` (the constant `LEVEL` of `permission_default` plus 3 in the other languages)
and let the command ask for that node only, not for a level too. A server older than
`soulshale.commands` 1.22 refuses this default.

Data without a command needs no approval: signs, containers, spawners, entities, items and
structures work as before. When data does hold a command, the whole call answers `DENIED` and
nothing is written.

`chunk_holds`, which tells what keeps a world loaded, names other plugins only to a plugin with
`lifecycle`, the capability of the list of running plugins (`plugins()`). It is safe, so a plugin
that asks for it gets it by default. Without it the plugin still sees how many chunks each of them
holds, and its own name. `generators`, the list of registered world generators, leaves out the
plugin's id the same way; the generator's name stays. So do the events that tell which plugin did
something: `by_plugin` in `BAN_CHANGE`, `OPERATOR_CHANGE`, `WHITELIST_CHANGE` and `WHITELIST_SWITCH`, and
`plugin` in `ENTITY_SPAWN`.

Who turned the whitelist on or off (`WHITELIST_SWITCH`) and who changed it (`WHITELIST_CHANGE`: `by` and
`by_player`) needs no approval. Use `WHITELIST_SWITCH` instead of `WHITELIST_TOGGLE`, not both: they come
for the same change, and only the first tells who made it.

A plugin always gets the commands it adds itself. Without `commands.watch` it may add handlers
for the command events (`PLAYER_COMMAND`, `SERVER_COMMAND`, `BLOCK_COMMAND`, `UNKNOWN_COMMAND`,
`TAB_COMPLETE`, and `COMMAND_MESSAGE`, which also has private messages), but they are not called;
the same goes for `COOKIE_RESPONSE` without `players.cookies`, `SERVER_LOG` without `server.log` and
`BAN_CHANGE` and `OPERATOR_CHANGE` without `server.lists`. With `commands.watch` a handler of
`COMMAND_MESSAGE` can also stop the message, by cancelling the event, and sees which command it is from and
who gets it (`command_kind`, `recipients_kind` and `recipients`). A plugin needs no capability to
complete its own commands: `Command::suggests` and
[`SuggestRequest::set_start`](https://github.com/hthoene/soulshale/blob/dev/docs/plugins-commands.md#suggestions)
do that, also for the last word of a line. `/wasm` stays yours: no plugin sees, refuses or changes it, whatever its
capabilities.

#### Packets that need more

Some packets do the same as a function with a capability of its own. For these a plugin needs that
capability besides `network.packets` (from Soulshale 0.1.0-beta.40 on):

| Packets | Capability |
|---|---|
| Seeing private messages (`/msg`, `/teammsg`) | `commands.watch` |
| Kicking a player | `players.kick` |
| Sending a player to another server | `players.transfer` |
| Asking for, storing and seeing cookies | `players.cookies` |
| Messages to a BungeeCord or Velocity proxy | `network.proxy` |
| Ending the login, starting or ending the configuration | `network.login` |

Without it the plugin does not get the packet, or sending it answers `DENIED`, and the console
names the `/wasm grant` command once. The server cannot tell every private text from other
messages: `/tellraw` and the private messages of plugins with commands of their own arrive as system
messages, which a plugin sees with `network.packets` alone. Such a plugin can also make a client
disconnect with a broken packet. So give `network.packets` only to plugins you trust.

What a plugin leaves behind keeps its limits, with every capability: the commands in blocks, items,
structures, signs and advancements it made cannot do more later than the plugin itself, whoever
uses them. When it runs a command of a native or Java plugin, that plugin's own threads count as
limited too until it is loaded again, because the server cannot tell what they work on. All Java
plugins count as one here. Limited threads cannot change the settings under `[plugins]`, manage
WebAssembly plugins or schedule tasks that run a command. Nothing else changes for them, and
nothing at all for what you type.

When a plugin asks for a dangerous capability you have not granted, it does not load. The
console shows the exact command, `/wasm grant my-plugin commands.console` (the plugin reloads),
and the line for `permissions.toml`:

```toml
[grants]
my-plugin = ["commands.console"]
```

Set `auto-grant = "none"` to grant nothing that `[grants]` does not list.

Some plugins name dangerous capabilities they can do without. They load all the same, and the
feature that needs one stays off until you grant it. `/wasm info my-plugin` lists these capabilities with
what the author says they are for:

```
Optional, in the author's words:
    commands.watch · not granted · Refuses commands in a region
```

A plugin cannot call a function its capabilities do not cover: the call answers `DENIED`, and
the console says once which capability is missing and how to grant it. A plugin that was packed
before a capability existed does not ask for it when it loads; you see that line when it first
needs it. Grant the capability only if you trust the plugin with it.

#### Functions of other plugins

Plugins can offer functions to each other: a shop tells its prices, an economy moves money. The
author of each function says who may call it.

- **Open** functions need no approval. Every plugin may ask a shop for a price.
- **Restricted** functions need yours when a WebAssembly plugin wants to call them. The call is
  refused, and the console shows the command once:

  ```
  /wasm grant my-menu plugins.call.shop
  ```

This lets `my-menu` call the restricted functions of `shop`, and of no other plugin. It works at
once, without a reload, and stays after a restart.

Some plugins divide their functions into several APIs, such as `shop:read` and `shop:delete`. Then
the console names the right for the one that is needed, `plugins.call.shop:read`, and the others stay
closed. `plugins.call.shop` opens all of them. Rights for a single API need a server with
`soulshale.hosting` 1.6; an older one knows only `plugins.call.shop`.

Ask yourself first:

- **Do you know why it needs this?** A shop menu that wants to use your shop makes sense. A plugin
  for colourful chat that wants to use your economy does not.
- **Do you trust it with that?** With the right for an economy plugin it can give and take money.

`/wasm info my-menu` shows what it may do. **To take a right back,** remove it from the plugin's line
under `[grants]` in `permissions.toml` and run `/wasm reload my-menu`.

A WebAssembly plugin cannot get around you through another one: when the plugin it calls has a
dangerous capability or right that it lacks itself, the open functions of that plugin need your
approval too.

#### Folders of other plugins

A WebAssembly plugin sees only its own folder. One that takes over from another plugin may ask to read
that plugin's files, for example to import your regions:

```
/wasm grant my-guard files.read.WorldGuard
```

This lets `my-guard` read everything in `plugins/WorldGuard`, and no other folder. It can change nothing
there. **Look into the folder first:** plugins often keep passwords there, such as the one of a database.
Only files and folders open; a pipe, a socket or a device in it does not.

- To take the right back, for example after the import, remove it from the plugin's line under
  `[grants]` in `permissions.toml` and run `/wasm reload my-guard`. A plugin that asks for it under
  `permissions` in its manifest does not load without it.
- The name is the folder's exact name, with the same capital letters. It may have letters, digits and
  `_`, `-`, `+`, `.`; a folder with a space in its name has to be renamed or copied.
- `plugins/wasm` is never allowed: it holds what you granted and the files of all WebAssembly plugins.
  Neither is `plugins/openbukkit`, the folder of the Java layer.
- Links are not followed: not in place of the folder, and not from inside it to somewhere else.

### Limits

Each plugin gets 64 MiB of memory unless it asks for more; its tables count too. What it asks for
itself it gets up to 256 MiB and a deadline of 100 ms (`auto-memory`, `auto-deadline`); the console
shows the line for `permissions.toml` that gives it more. A callback on a
world thread warns once after 5 ms and stops the plugin after 50 ms, also while it sleeps or
waits. Global tasks and commands get 1 s and 2 s; `load`, `enable` and tasks on other threads 1 s
and 10 s. Change memory and the world deadline per plugin in `permissions.toml`:

```toml
max-memory = 1024        # MiB, the most any plugin gets
max-deadline = 1000      # ms, the longest hard deadline any plugin gets

[limits.my-plugin]
memory = 128             # MiB
deadline = 100           # ms: stops the plugin
soft-deadline = 10       # ms: a warning, once
```

While a callback sleeps or waits, no other callback of the plugin runs: no task, event or answer of
its own can end the wait. A wait for a time after the deadline therefore stops the plugin at once,
and so does a lock or condition only another thread could release. Many short waits in a loop, for
a value another callback would set, end at the deadline. Return from the callback instead and do the
rest in the task, event or answer you wait for.

Time the server spends on a plugin's calls does not count towards these deadlines, but it has
limits of its own: one callback on a tick ends after 10 s in all, and a plugin that keeps ticks
waiting for 27 of 30 seconds is stopped.

What the server keeps for a plugin has a limit too, so that one plugin cannot fill the server's
memory. A call that goes over it answers `LIMIT`; nothing is lost:

| What | Limit |
|---|---|
| Item stacks, containers, structure templates, structures it places in parts and chunk captures it holds | As many bytes as its memory limit, and 16,384 at once |
| Handlers, tasks and other callbacks | 10,000 at once, with ended ones whose data the plugin has still to free |
| Chunks it keeps loaded | 4,096, and 512 held by a request (`HOLD`) |
| Permission nodes with a default | 4,096 |
| Permission nodes granted at once | 1,024 for each player |
| Commands at once | 1,024 |
| Open files | 1,024 |
| Its folder | 1 GiB and 100,000 files (`storage`, `files`) |
| Lines in the log | 50 a second (`log-lines`), more are dropped |
| Its `.wasm` file | 128 MiB (`max-file`) |

The names in brackets are the settings in `permissions.toml`.

A garbage collection in a plugin that uses the WebAssembly GC heap (Java) cannot be stopped
halfway: it copies up to half the heap before the deadline is checked again. With the default
limit that takes milliseconds; with a limit like `max-memory = 1024` a plugin that keeps its
heap nearly full can pause its thread for several hundred milliseconds before it is stopped.
Give large limits only to plugins you trust.

### Chat handlers that wait

A chat handler that asks a web service or a database gets time for it with the flag `BESIDE_TICKS`
(4096, `soulshale.events` 1.110): `load.on::<event::PlayerChat>().beside_ticks()` in Rust,
`SubscribeFlagBesideTicks` in Go, `Abi.SubscribeFlag.BesideTicks` in C# and
`Abi.SubscribeFlag.BESIDE_TICKS` in Java. While every plugin that listens to chat asks for it, the
server calls the handler on a chat thread, so only the messages of that player wait. The handler may
then take as long as a background task (10 seconds, and 30 with the server's work for it), and the
table below applies to the plugin's other callbacks meanwhile. One listener without the flag brings
chat back into the tick for all, with the usual deadline: `beside` of the event tells which it is.

The worlds go on between two calls of the handler: do not read an item, change it and set it again,
or it can be lost or doubled. [More about such handlers](https://github.com/hthoene/soulshale/blob/dev/docs/plugins-events.md#handlers-that-wait).

### While a background task runs

A plugin's background task (`run_async`, `Owner::Background`) may take up to 10 seconds, and 30 with
the server's work for it. Meanwhile the worlds, the players and **all other plugins** go on, also
when the task sleeps or waits for the server. The plugin itself does one thing at a time, so until
its task returns:

| What the plugin would get | What happens |
|---|---|
| Events that can be cancelled | The server waits a moment, then cancels the event: a plugin that protects something never lets it pass |
| Commands, functions for other plugins, placeholders, economy, groups and protection | They fail (`BUSY`) after the same moment. The plugin did nothing, so the caller may try again |
| Tasks in a world or on the server | One that runs once runs later. One that repeats at least once a second misses the run |
| Events every tick (`TICK_START`, `TICK_END`, `PLAYERS_MOVED`, `PLAYERS_CARRIED`, `ENTITIES_MOVED`, `VEHICLE_MOVE`, ...) | The plugin misses them |
| Tasks that repeat less often | One run comes later, however many were due |
| Events that only tell something (a player sneaks, answers a form, changes the language, a reload of the data packs ended), those in `late-events`, and the end of a trim job (`begin_remove_chosen`, `begin_restore`, `begin_places`), a check of data packs (`begin_check_packs`) or a profile lookup (`begin_lookup_profile`) | They come later, in their order |
| A player joins (`PLAYER_JOIN`, and `ENTITY_WORLD_CHANGE` for the arrival in the world) | Only that player waits, on the loading screen and for 10 seconds at most; then the server waits until the task returns. This needs a server with `soulshale.hosting` 1.8, older ones wait at once |
| Everything else: a player leaves, respawns or changes the world, a mob dies, and whatever decides about items or a life (`ENTITY_DROPS`, `PLAYER_DEATH`, `BLOCK_DROP`, `ENTITY_SPAWN`) | The server waits until the task returns, so nothing is lost or doubled |

"A moment" is 250 ms in any 5 seconds, for all of them together, and never because of a task that has
run for less than 50 ms. The console names the plugin once. **Authors: let a task return instead of
sleeping in it,** and schedule the next one with a delay. With `threading = "per-owner"` the plugin's
events in the worlds run beside its tasks; only what runs outside of a world waits for them.

While a player waits to join, the plugin starts no new background task, so its handler gets its turn:
such a task begins up to 250 ms after the player joined, and 10 seconds late at most.

Threads of other plugins may call the plugin's functions all the time. The server still gets its turn
after the call that runs and a few others at most. Once the plugin is to be turned off or
reloaded, those threads get `DISABLED`, and only the call that runs is waited for.

**What comes later** comes once and in order, before the plugin's next task, command or event, or in
the next ticks when there is none. By then the server has gone on: the player may have left, and a text the
handler sets (the join message) no longer changes anything. Generators, logins, the voice chat,
suggestions and calls that answer the server or another plugin may run before it. When 4,096 events or
1 MiB wait, the server waits for the plugin with the next ones; the console says so once. The ends of
reloads have 16 MiB of their own. The ends of trim jobs, data pack checks and profile lookups always wait;
while 16 do, the plugin begins no other job (`LIMIT`). Turning the
plugin off, a reload and the server's stop deliver what waits before `disable`. After a crash it is gone,
and the console says how much it was.

**Authors:** a plugin that can do without the moment itself names more events in its manifest, and the
server no longer waits for it there:

```toml
late-events = ["PLAYER_JOIN", "ENTITY_DEATH"]
```

Do that for a greeting or a counter. Do not do it when the handler sets or saves an inventory, or reads the
mob or player the event is about: a player may have put items away before a late `PLAYER_JOIN` replaces
the inventory, and at a late `PLAYER_LEAVE` or `ENTITY_DEATH` the player or mob is gone. Events a handler
can cancel or change, and all with items, are refused there: the plugin does not load.

`/wasm reload` and turning a plugin off let its running task end first, while the server goes on. Its
tasks that still wait for their turn no longer run.

### When a plugin crashes

A crash (a panic, an endless loop past its deadline, running out of memory, a stack overflow)
stops only that plugin. It is disabled at once, removed in the next tick, and what it still
held is released (item stacks are logged with their contents). `/plugins` and `/wasm list`
show it as crashed. It starts again on its own after 10 seconds, 1 minute and 5 minutes; after the
fourth crash it stays off (`restart = false` in `permissions.toml`: after the first). Half an hour
without a crash starts the count anew.
`/wasm reload <id>` starts it at any time. A plugin that crashed while starting at the last two
starts is skipped once.

A plugin that protects something can name the events that stay cancelled until it runs again, with
`cancel-on-crash = ["BLOCK_BREAK"]` in its manifest ([more](#events-that-stay-cancelled)). If your server must not run without a plugin at
all, add it to `required` under `[plugins]` in `soulshale.toml`: until it runs again, also between
these restarts, only operators can join
([Required plugins](https://github.com/hthoene/soulshale/blob/dev/docs/plugins.md#required-plugins)).

### `/wasm`

| Command | What it does |
|---|---|
| `/wasm` or `/wasm list` | The plugins with version and state; click one for details |
| `/wasm info <id>` | Its state, memory, deadlines, calls, time and capabilities |
| `/wasm reload [<id>]` | Loads a plugin again from its file (keeping its state if it supports that); without an id: every plugin and every new file |
| `/wasm disable <id>` | Pauses a plugin until the next start: its handlers, tasks and commands are skipped |
| `/wasm enable <id>` | Resumes it, also one that was turned off with `/soulshale plugins disable` |
| `/wasm grant <id> <capability>` | Grants a capability and reloads the plugin; its commands work at once. For the rights that start with `plugins.call.` no reload is needed |
| `/wasm approve <file>` | Gives a waiting file the id it asks for, with the grants and the folder of that id |

The commands need permission level 3.

To turn a plugin off **for good**, use `/soulshale plugins disable <id>` (level 4): it is stopped and
stays off after a restart until `/soulshale plugins enable <id>` or `/wasm enable <id>`
([Turning plugins off and on](https://github.com/hthoene/soulshale/blob/dev/docs/plugins.md#turning-plugins-off-and-on)).
This needs a server newer than 0.1.0-beta.37.

## For plugin authors

Building a plugin with an AI agent? Start with
[Building plugins with an AI agent](https://github.com/hthoene/soulshale/blob/dev/docs/plugins-agents.md)
(native and WebAssembly plugins alike) and copy its
[AGENTS.md template](https://github.com/hthoene/soulshale/blob/dev/docs/plugin-agents-template.md)
into your plugin's repository.

### Rust

A Rust plugin is written once and built twice: as a native plugin and as a WebAssembly plugin.
The tool `soulshale-wasm` creates such a project and builds it.

#### A new plugin

1. Install [Rust](https://rustup.rs), [git](https://git-scm.com) and the tool:

   ```sh
   cargo install --locked --git https://github.com/hthoene/soulshale-wasm --tag v0.1.10 soulshale-wasm-pack
   ```

   `--tag` names the tool that fits the newest Soulshale release. When you update your server, run
   the command from this page again.

2. Create the project. The folder's name becomes the plugin's id:

   ```sh
   soulshale-wasm new my-plugin
   cd my-plugin
   ```

3. Build it:

   ```sh
   soulshale-wasm build
   ```

4. Copy **one** of the two files to your server and restart it. Do not install both: they are the
   same plugin.

   | File | Copy it into | Runs on |
   |---|---|---|
   | `dist/my-plugin.soul` (native) | `plugins/` | The system you built it on |
   | `dist/my-plugin.wasm` (WebAssembly) | `plugins/wasm/` | Every system |

5. Join the server: it greets you, and `/hello` answers. The code is in `src/lib.rs`, the
   plugin's name, version and authors are in `plugin.toml`.

`soulshale-wasm build --native` or `--wasm` builds only one of them.

#### Start from a template

A library can offer its own starter project. Name its folder or its git address, if you like with a
branch or tag:

```sh
soulshale-wasm new my-plugin --template https://github.com/someone/their-template#v1
```

`new` only copies files and fills in the names. `build` then runs the project's code like that of any
Rust project, so use templates you trust.

**Make a template.** It is a normal plugin project in the top folder of a repository, with
placeholders where the names belong. They are valid names, so `soulshale-wasm build` also builds the
template itself. For `soulshale-wasm new my-shop` they become:

| Placeholder | Becomes | Use it for |
|---|---|---|
| `__plugin_id__` | `my-shop` | `id` in `plugin.toml`, `name` in `Cargo.toml`, permissions |
| `__plugin_name__` | `My Shop` | `name` in `plugin.toml`, texts |
| `__plugin_crate__` | `my_shop` | The crate's name in Rust code and in file names |
| `__PluginType__` | `MyShop` | The plugin's type in Rust code |

They work in every text file and in the names of files and folders. For the versions, end the line of
the dependency in `Cargo.toml` with a comment. `new` then puts in the version `soulshale-wasm versions`
prints, keeps settings such as `features`, and removes the comment:

```toml
[dependencies]
soulshale-plugin = "2" # __plugin_sdk__

[target.'cfg(target_arch = "wasm32")'.dependencies]
soulshale-wasm-guest = "0.1" # __plugin_guest__
```

Leave the comments out if your library decides the versions. Good to know:

- `new` names other `__plugin_…__` and `__Plugin…__` it finds and leaves them as they are.
- `.git` and the top folders `target` and `dist` are not copied.
- A link must lead to a file of the template. Any other link stops `new` before it writes anything.

#### One `.soul` for every system

A native library runs only on the system it was built for. A `.soul` file can hold the libraries
of several systems; `build` says which ones are in it.

- **On your computer** it holds the library of your system. That suits testing and your own
  server, if it runs the same system.
- **On GitHub** the project's workflow (`.github/workflows/build.yml`) builds the library on Linux
  (x86_64, aarch64), Windows (x86_64) and macOS (aarch64, x86_64) and puts all five into one
  `.soul` that runs everywhere, with the `.wasm` next to it. Push the project to GitHub, open the
  run under **Actions** and download **plugin**. Share these files.

A library built on Linux needs a system at least as new as yours. The workflow builds with an old
glibc (2.28), so its `.soul` runs on older distributions too.

#### Convert an existing native plugin

1. Install the tool (step 1 above) and go to the plugin's folder, the one with `plugin.toml`.
2. Run `soulshale-wasm versions`. It prints the SDK and the guest adapter that belong together.
   Put its lines into `Cargo.toml`, in place of your `soulshale-plugin` line:

   ```toml
   [dependencies]
   soulshale-plugin = "=2.1.0"

   [target.'cfg(target_arch = "wasm32")'.dependencies]
   soulshale-wasm-guest = "=0.1.5"
   ```

   These numbers are an example: take the ones the tool prints.

   If a library you use, such as SoulKit, already brings both, leave the lines out and skip step 3.
   If the plugin also uses `soulshale_plugin` itself, name exactly the version the library names.

3. Add this to `src/lib.rs`. Only the WebAssembly build uses it; the native plugin stays as it is:

   ```rust
   #[cfg(target_arch = "wasm32")]
   use soulshale_wasm_guest as _;
   ```

4. Install the WebAssembly target once: `rustup target add wasm32-wasip2`.
5. Run `soulshale-wasm build`.

`plugin.toml` describes both kinds; a `wasm-plugin.toml` is not needed. Permission nodes should
start with the plugin's id (`my-plugin.use`), or the owner of the server has to approve them.

To build both on GitHub too, create a new project in another folder and copy its
`.github/workflows/build.yml` and `rust-toolchain.toml`.

#### What `build` tells you

WebAssembly plugins cannot do everything a native one can
([What differs from a native plugin](#what-differs-from-a-native-plugin)). `build` still makes the
`.soul`, and says what is in the way of the `.wasm`:

- **The plugin uses something that is missing**, such as services between plugins, a world
  generator, threads of its own or the network. The `.wasm` is built, and `build` lists the file
  and the line of each use; that code fails when it runs.
- **A crate does not build for WebAssembly.** There is no `.wasm`; `build` names the crate and what
  needs it.
- **The SDK and the guest adapter do not match.** There is no `.wasm`; `soulshale-wasm versions`
  prints lines that do. If they come through a library, use a version of it whose two match.
- **There are two SDKs or two guest adapters**, often one from `Cargo.toml` and one from a library.
  There is no `.wasm`; `build` names each version and what brings it. All have to ask for the same.

`build` reads your own source for the usual names. It does not see what a dependency does, or a
call behind another name: test the `.wasm` on a server too.

Code only for the native plugin gets `#[cfg(not(target_arch = "wasm32"))]`, and a crate only for
it goes into its own section of `Cargo.toml`:

```rust
#[cfg(not(target_arch = "wasm32"))]
soulshale_plugin::provide_service("greeter", 1, &GREETER)?;
```

```toml
[target.'cfg(not(target_arch = "wasm32"))'.dependencies]
some-crate = "1"
```

#### Versions

A plugin runs on the Soulshale release it was built for and on newer ones, not on older ones.
`new` and `versions` therefore take the newest release. For an older one name its tag:
`soulshale-wasm new my-plugin --server <tag>`.

The two versions are exact (`=`) on purpose: only the SDK and the guest adapter of one release fit
together, and `cargo update` leaves them alone. Change both at once, with the lines `versions` prints.

A library for plugins, such as the types of another plugin's functions, should ask for
`soulshale-plugin = "2"`. Then your plugin and the library share one SDK. With an SDK from git in one
of them there would be two, and Rust treats their types as different.

Both packages are on [crates.io](https://crates.io/crates/soulshale-wasm-guest) since
Soulshale 0.1.0-beta.40. For older releases `new` and `versions` name commits on GitHub instead.

#### Without the tool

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

### Go

The Go SDK (`sdk/go`, module `github.com/hthoene/soulshale-wasm/sdk/go`) builds with Go 1.27.1
or newer and [componentize-go](https://github.com/bytecodealliance/componentize-go). The plugin
API is in the generated packages under `bindings/imports` (one per interface, e.g.
`soulshale_players_api`); the package `soulshale` adds the lifecycle, a subscribe function per
event kind (`OnPlayerJoin`, …), commands and the constants of the API (`LogLevelInfo`, …).

```go
package main

import (
	ss "github.com/hthoene/soulshale-wasm/sdk/go"
	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_core_types"
	"github.com/hthoene/soulshale-wasm/sdk/go/bindings/imports/soulshale_events_api"
)

func init() {
	ss.Register(ss.Plugin{Load: func(soulshale_core_types.Owner) error {
		_, err := ss.OnPlayerJoin(func(e *soulshale_events_api.PlayerJoinEvent) error {
			return ss.SendMessage(e.Player, ss.Plain("Welcome, "+e.Name+"!"))
		})
		return err
	}})
}

func main() {}
```

```sh
sdk/go/build.sh my-plugin/ my-plugin.wasm     # the folder of the plugin's go.mod
soulshale-wasm pack my-plugin.wasm --manifest wasm-plugin.toml
```

`examples/hello-go` greets players, adds `/hello` and offers two functions to other plugins. A handler gets the event's record and
may change it (`e.Header.Cancelled = 1`); a failed call answers an `*soulshale.Error`, and
`soulshale.Check` turns the result of any binding call into a value and an error.

### C#

The C# SDK (`sdk/dotnet`) builds with the .NET 10 SDK (Linux or Windows, x64) and
[componentize-dotnet](https://github.com/bytecodealliance/componentize-dotnet), which compiles
the plugin ahead of time and generates the bindings of the API at build time. The project
imports `Soulshale.props`:

```xml
<Project Sdk="Microsoft.NET.Sdk">
  <Import Project="path/to/soulshale-wasm/sdk/dotnet/Soulshale.props" />
</Project>
```

```csharp
using System.Runtime.CompilerServices;
using Soulshale;

public sealed class MyPlugin : Plugin
{
    [ModuleInitializer]
    internal static void Init() => Register(new MyPlugin());

    public override void Load(CoreTypes.Owner owner) =>
        Events.OnPlayerJoin((ref EventsApi.PlayerJoinEvent e) =>
            SendMessage(e.player, Plain($"Welcome, {e.name}!")));
}
```

```sh
sdk/dotnet/build.sh MyPlugin.csproj my-plugin.wasm
soulshale-wasm pack my-plugin.wasm --manifest wasm-plugin.toml
```

The interfaces of the API have short names (`PlayersApi`, `EventsApi`, `CoreTypes`, …), the
constants are in `Soulshale.Abi` (`LogLevel.Info`, `Event.PlayerJoin`, …). A failed call throws
a `SoulshaleException` (`Plugin.Call` turns the binding's exception into one); an exception a
handler throws fails the callback with its status. `examples/hello-dotnet` greets players,
adds `/hello` and offers two functions to other plugins.

### Java

The Java SDK (`sdk/java`) compiles Java with [TeaVM](https://teavm.org) 0.17.1 (from Maven
Central) to WebAssembly GC; `soulshale-wasm componentize-java` turns TeaVM's module into a
component. It builds with JDK 21 or newer and Gradle 9. The project applies
`sdk/java/soulshale.gradle` after the plugins `java` and `org.teavm`, and names its plugin class
in `src/main/resources/META-INF/services/soulshale.Plugin`:

```kotlin
plugins {
    java
    id("org.teavm") version "0.17.1"
}

repositories {
    mavenCentral()
}

apply(from = "path/to/soulshale-wasm/sdk/java/soulshale.gradle")
```

```java
package my;

import soulshale.Events;
import soulshale.Plugin;
import soulshale.wit.CoreTypes;

public final class MyPlugin extends Plugin {
    @Override
    public void load(CoreTypes.Owner owner) {
        Events.onPlayerJoin(e -> sendMessage(e.player, plain("Welcome, " + e.name + "!")));
    }
}
```

```sh
gradle soulshalePlugin      # build/soulshale/<project>.wasm, packed with wasm-plugin.toml
```

The plugin API is in `soulshale.wit`, one class per interface (`PlayersApi`, `EventsApi`,
`CoreTypes`, …) with its records as nested classes of public fields; the constants are in
`soulshale.Abi` (`Abi.LogLevel.INFO`, `Abi.Event.PLAYER_JOIN`, …). Unsigned WIT numbers use the
Java type of their width (`u32` as `int`, `u64` as `long`; `u8` and `u16` as `int`). A failed
call throws a `SoulshaleException`; an exception a handler throws fails the callback with its
status. A handler may change its record (`e.header.cancelled = 1`). Specs that take a callback
get its index from `Callbacks.register` with a type of `soulshale.Fns`; `Plugin.command` and
`Plugin.schedule` cover simple commands and tasks. `examples/hello-java` greets players,
adds `/hello` and offers two functions to other plugins.

TeaVM compiles a subset of the JDK, so not every Java program runs:

- **No reflection** beyond what TeaVM resolves while it compiles (`ServiceLoader` with
  `META-INF/services` works), so libraries built on reflection, bytecode generation or JNI do
  not.
- **No threads:** `Thread.start`, `Thread.sleep` and timers fail. Use the scheduler
  (`Plugin.schedule`).
- **No files or network** through Java's classes, and no local time zone (`java.time` in UTC
  works; `Date.toString` does not).
- Many libraries are unavailable: TeaVM fails the build when a class or method they need is
  missing from its class library. `java.util` collections, strings, `StringBuilder`,
  `String.format`, streams and lambdas work.
- `Math` comes from the SDK (the fdlibm algorithms, within the 1 ulp Java allows),
  `System.currentTimeMillis` and `Math.random` from WASI, and `System.out` and `System.err` go to
  the server's log.
- Objects live in the WebAssembly GC heap, which counts towards the plugin's memory. Allocating
  an object costs a few microseconds today, much more than on a JVM: keep handlers that run
  often low on allocations.
- Only about a quarter of the memory limit holds live objects: the heap grows by doubling and
  stops below the limit (64 MiB give a 32 MiB heap), and the collector keeps half of it free to
  copy into. As a rule of thumb, set the limit to 4 × the live objects you expect.

### Offer and call functions

A plugin can offer functions to other plugins and call theirs, whatever those are built with:
WebAssembly, native or Java. Every function is **open** or **restricted**; you have to say which,
otherwise the plugin does not build.

| | Who may call it | For what |
|---|---|---|
| **Open** | Every plugin | What gives the caller no power: asking for a price |
| **Restricted** | A WebAssembly plugin only after the owner of the server allowed it | Everything else: giving money |

Not sure? Take restricted. The guide
[Functions other plugins call](https://github.com/hthoene/soulshale/blob/dev/docs/plugins-calls.md)
explains versions, errors and events, with the Rust SDK. A Rust plugin uses the same source for
both kinds. The other SDKs look like this.

**Go**

```go
// In Load:
_, err := ss.Offer("shop", 1, 0).
	Open("price", func(call *ss.FunctionCall) (ss.Data, error) {
		item, err := call.Text("item")
		return ss.Data{"price": prices[item]}, err
	}).
	Restricted("give_money", giveMoney).
	Register()

// In another plugin, from Enable on:
var shop = ss.NewPluginApi("shop", 1, 0)

answer, err := shop.Call("price", ss.Data{"item": "diamond"})
```

**C#**

```csharp
// In Load:
new ApiOffer("shop", 1, 0)
    .Open("price", call => new Data { ["price"] = prices[call.Request.Text("item")] })
    .Restricted("give_money", GiveMoney)
    .Register();

// In another plugin, from Enable on:
private readonly PluginApi shop = new("shop", 1, 0);

var price = shop.Call("price", new Data { ["item"] = "diamond" }).Float("price");
```

**Java**

```java
// In load:
new ApiOffer("shop", 1, 0)
        .open("price", call -> new Data().with("price", prices.get(call.request().text("item"))))
        .restricted("give_money", this::giveMoney)
        .register();

// In another plugin, from enable on:
private final PluginApi shop = new PluginApi("shop", 1, 0);

double price = shop.call("price", new Data().with("item", "diamond")).number("price");
```

**C and C++:** include `soulshale_calls.h`. Its first comment shows both sides, `examples/hello-c`
offers two functions.

```c
static const SoulOffered functions[] = {
    SOUL_OPEN("price", price),
    SOUL_RESTRICTED("give_money", give_money),
};
soul_offer(interop, self, "shop", 1, 0, functions, 2, NULL, NULL);
```

A function that has to wait for something answers later: `OpenLater` and `RestrictedLater` get an
`Answer` to send. `CallLater` calls without waiting; the answer comes to a function of yours, exactly
once. In Java the names start with a small letter, in C they are `SOUL_OPEN_LATER`,
`SOUL_RESTRICTED_LATER`, `soul_answer` and `soul_call_later`.

The code of a failed call says whether the function ran:

| Code | Did it run? | What to do |
|---|---|---|
| `BUSY` | No | Call later, or try again in a later tick |
| `DENIED` | No | The owner of the server has to allow it; the console names the command |
| `NOT_FOUND`, `DISABLED` | No | The other plugin is not there |
| `LIMIT`, `INVALID_ARGUMENT`, `WRONG_PHASE` | No | Change your call |
| `UNCLEAR` | **Maybe**, or yes but you cannot read its answer | **Do not call again**, or money arrives twice. Ask the other plugin what happened |
| `ERROR` | Yes | The function failed; the text says why |

`BUSY` and `UNCLEAR` are in the group `InteropStatus`, the others in `Status`.

A field of an **answer** that is missing or of another type also ends with `UNCLEAR`, because the function ran.
A field of a **request** ends with `INVALID_ARGUMENT` in your function, and the caller gets `ERROR`. So read the
whole request before you change something. In C the `soul_read_` functions answer 0 for both: after a call that
ended with `OK`, this means that the function ran.

**Calling back ends with `BUSY`.** Your plugin does one thing at a time. While it waits for the answer
of `shop`, nobody can call it, not even `shop`: a call back gets `BUSY`. That is intended, and trying
again in the same call does not help. Send what the other plugin needs along in your request, or let
it ask with `CallLater`, which runs after your call is done
([more](https://github.com/hthoene/soulshale/blob/dev/docs/plugins-calls.md#calling-back-busy)).

You can call other plugins from `enable` on. On a server before `soulshale.hosting` 1.6 a call in
`enable` itself still ends with `WRONG_PHASE`; make it in a task there.

The events plugins send each other are in the Rust SDK only. In the other SDKs `EventsApi` has them
as bytes ([the format](https://github.com/hthoene/soulshale/blob/dev/docs/plugins-calls.md#what-you-can-send)).

#### Functions for AI agents

A server owner may let an AI agent help on the server. A plugin that connects AI agents finds the
functions of yours by itself when you offer them as an API named `<your plugin id>:tools`: an open
function `describe` lists the others and says what each one is for. If an owner may want to use or change
something in your plugin, offer it this way.

- What only reads is open, or restricted when not everybody may know the answer. What changes something
  is **restricted**.
- Never offer passwords, keys, addresses, free console lines, SQL or file paths.
- The owner does not have to approve that you offer tools. Only if your manifest has a `permissions` list
  of its own, it needs the safe capability `interop`.
- Your plugin works the same when nobody reads them.

It works in every language, with the offer shown above. The fields and an example:
[Functions for AI agents](https://github.com/hthoene/soulshale/blob/dev/docs/plugins-calls.md#functions-for-ai-agents).
How to choose good tools:
[Tools for AI agents](https://github.com/hthoene/soulshale/blob/dev/docs/plugins-agents.md#tools-for-ai-agents).

### The manifest

Rust plugins built with `soulshale-wasm build` need no `wasm-plugin.toml`: id, name, version,
authors, description, website and `separate-values` come from `plugin.toml`. Add the file only for
what is special to the WebAssembly plugin (`permissions`, `optional-permissions`, `memory`,
`deadline`, `threading`, `cancel-on-crash`), with just those lines; what it sets wins over
`plugin.toml`.

`soulshale-wasm pack` writes the manifest into the component and prints the capabilities it
requests. Without a `permissions` list it requests every safe capability of the interfaces
the plugin uses, and its folder. List a dangerous capability yourself when the plugin needs it,
so that the owner is asked before the plugin runs.

```toml
id = "my-plugin"          # a-z, 0-9, _ and - (not native, lang, data, assets, wasm)
name = "My Plugin"
version = "1.0.0"
authors = ["You"]
description = "What it does."
website = "https://example.org"
permissions = ["players.read", "players.write", "events", "storage"]
memory = 128              # MiB it needs (optional)
deadline = 100            # ms, the hard deadline of its tick callbacks (optional)
threading = "per-owner"   # optional, see below
cancel-on-crash = ["PLAYER_CHAT"]   # events that stay cancelled while it is crashed (optional, see below)
late-events = ["PLAYER_JOIN"]       # events that may come later while its background task runs (optional)
separate-values = true    # each world needs its own game rules, weather, time, difficulty (optional)
```

`separate-values` counts only while the server's setting `worlds.separate-values` is `"auto"`, and
from the next start on when the plugin was added to a running server
([Game rules, weather, time and difficulty](https://github.com/hthoene/soulshale/blob/dev/docs/worlds.md#game-rules-weather-time-and-difficulty)).
`world_flag::SEPARATE_VALUES` in `worlds.info` tells the plugin which mode is in force. It needs a server
with `soulshale.hosting` 1.7; on an older one the console says which setting to change.

#### Events that stay cancelled

`cancel-on-crash` names the events a crashed plugin would have decided, for a plugin that protects
something. They stay cancelled until it runs again, on the whole server. Two kinds of names work:

- **An event**, such as `BLOCK_BREAK`: every event of this kind.
- **A single action** of `GAMEPLAY_ACTION`, such as `GAMEPLAY_ACTION.HANGING_BREAK`: only this one.
  `GAMEPLAY_ACTION` alone stands for all its actions, from a charged creeper to a boat somebody
  places.

```toml
cancel-on-crash = ["BLOCK_BREAK", "GAMEPLAY_ACTION.HANGING_BREAK", "GAMEPLAY_ACTION.HANGING_PLACE"]
```

- The plugin needs a handler for the event. Only events it handles stay cancelled.
- A name the layer does not know stops the plugin from loading, and the console says which one. A
  layer up to 0.1.5 knows no single actions and says the same.
- Some actions come as an event of their own, such as `ENTITY_MOVE`. Name that event; the console
  tells you if you name the action.

`pack` and `build` warn about a key that is none of these and not `api`, such as a misspelled one;
it does nothing.

#### Capabilities the plugin can do without

`permissions` are demanded: without the owner's grant the plugin does not load. Is a dangerous
capability only for one feature? Name it as optional, with what it is for in one sentence. The owner
reads that sentence before deciding, so say what they get:

```toml
[optional-permissions]
"commands.watch" = "Refuses commands in a region"
```

The quotes around the name are needed. Put this table after all other lines of the file.

The plugin then loads without the grant. **Ask before you use it**, and leave the feature off when it
is missing:

| Language | Does the plugin have it? |
|---|---|
| Rust | `soulshale_wasm_guest::granted("commands.watch")` |
| Go | `ss.Granted("commands.watch")` |
| C# | `Granted("commands.watch")` in the plugin class |
| Java | `granted("commands.watch")` in the plugin class |
| C and C++ | `soul_granted("commands.watch")` of `soulshale_wasm.h` |

A native plugin needs no grant. In a Rust project that builds both:

```rust
fn may(capability: &str) -> bool {
    #[cfg(target_arch = "wasm32")]
    return soulshale_wasm_guest::granted(capability);
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = capability;
        true
    }
}
```

- The question itself needs no capability. A name nobody knows answers `false`.
- Ask in `load`: a grant reloads the plugin. Only `plugins.call.<plugin>` changes while it runs.
- Without asking, the call answers `DENIED`, or the handler is not called, and the console names the
  missing capability once.
- A layer up to 0.1.5 does not load a plugin that asks; its log names `granted`. It ignores
  `optional-permissions`.

`soulshale-wasm inspect my-plugin.wasm` shows the manifest and the imports of a component.

### Reading another plugin's folder

A plugin that imports the files of another one asks for that plugin's folder, by its exact name in
`plugins/`:

```toml
permissions = ["events", "storage", "files.read.WorldGuard"]
```

The folder is then at `/plugins/WorldGuard`, for reading only:

```rust
let folder = if cfg!(target_arch = "wasm32") { "/plugins/WorldGuard" } else { "plugins/WorldGuard" };
let config = std::fs::read_to_string(format!("{folder}/config.yml"))?;
```

- The capability is dangerous: the owner has to grant it, and the plugin does not load before that. Name
  one capability for each folder; there is none for all of `plugins/`.
- Does the plugin need the folder only once, for an import? Then name the capability under
  `[optional-permissions]` instead ([above](#capabilities-the-plugin-can-do-without)): the plugin also runs
  without it, `granted("files.read.<folder>")` says whether it may read, and the owner can take it back
  after the import.
- If there is no such folder, the plugin loads and opening the files fails with "not found". A folder
  that appears later is there after `/wasm reload <id>`.
- Writing, renaming and deleting there fail, and so does a link that leads out of the folder. Copy what
  you want to change into `/data`.
- A layer up to 0.1.5 does not know the capability and does not load the plugin; its log names it.

### Translations

A plugin's own text keys are translated by the server for each player, as for a native plugin
([Plugin translations](https://github.com/hthoene/soulshale/blob/dev/docs/plugins.md#plugin-translations)).
Put one file per locale into `lang/` beside `plugin.toml` or `wasm-plugin.toml`, in the format of Minecraft's
language files (`lang/en_us.json`, `lang/ru_ru.json`, `lang/de.json`):

```json
{ "myplugin.greeting": "Hello, %s!" }
```

`soulshale-wasm build` and `pack` put them into the component (`pack --lang <folder>` names another folder;
`inspect` lists them), and the layer registers them before the plugin's `load`. Send the key
as a translatable text (`Component::translatable("myplugin.greeting").args([name])` in Rust)
and each player sees the pattern of their language, else of its language alone, else of
`en_us`. At runtime the plugin adds or removes patterns through `soulshale.translations`
(`soulshale_plugin::translations::register` in Rust; the `translations` interface in the
other SDKs). Item names and lore stay untranslated, as on Paper; `translations.pattern`
gives the pattern for them. The `hello` example answers `/hello` this way.

### What differs from a native plugin

- **`upgrade_chunk`** needs the capability `data.upgrade`. While it runs, no other callback of the plugin
  runs; in a background task it holds up nobody else
  ([more](#while-a-background-task-runs)), elsewhere the server's ticks wait for it. So convert
  many or large chunks in `load` (60 seconds in all), or one at a time with pauses. The chunk and the result (up to 35 MiB)
  must fit into the plugin's memory.
- **Files:** the plugin sees only its own folder, as `/data`. `lifecycle.data_dir` answers
  `/data`. With the capability `files.read.<folder>` it also reads the folder of one other plugin
  ([Reading another plugin's folder](#reading-another-plugins-folder)). There is no network.
- **Contexts** are valid only in the callback that received them; using one later answers
  `WRONG_PHASE`.
- **Handles** (item stacks, containers, chunk captures) are numbers of this plugin: a handle
  it did not get, or one it released, answers `NOT_FOUND`.
- **Not available:** native service tables (`provide_service`, `find_service`; the standard
  contracts of `soulshale.services` work), world generation providers with the ids they offer
  (`generator_ids`), the permission provider, structure transformers and plugin hosting. They answer `UNSUPPORTED`.
- **Your own world generator:** a WebAssembly plugin cannot compute chunks. For a world of plots and
  roads it does not need to: `NewWorld::generator("pattern")` describes a piece of the world, and the
  server repeats it endlessly, also while the plugin is off. It needs `worlds.manage` and a server
  with `soulshale.worlds` 1.37; older ones answer `INVALID_ARGUMENT`. The format is in
  [Repeat a pattern](https://github.com/hthoene/soulshale/blob/dev/docs/plugins-worlds.md#repeat-a-pattern).
- **Trimming chunks:** `begin_remove_chosen` removes the chunks you name and `begin_restore` puts them
  back (`trims::remove_chosen` and `trims::restore` in Rust, `soulshale.trim` 1.3). They return at once
  and tell you the end later, so they work everywhere. `places`, `remove`, `remove_chosen`, `restore`
  and `backup` wait for the world, which only a thread of the plugin's own may do: they answer
  `WRONG_OWNER` and change nothing. Soulshale 0.1.0-beta.40 and older do not refuse them, and the
  server can hang, so do not call them there. Never write a removed chunk back yourself and restore
  it too: its chests would be there twice.
- **Places a trim should leave alone:** `begin_places` (`trims::places` in Rust, `soulshale.trim` 1.4,
  older servers answer `UNSUPPORTED`) needs no right and works everywhere. The plugin names a
  rectangle of chunks (`PlacesIn::Chunks` in Rust, `min-x` to `max-z` of `trim-places-spec`) or the whole
  world (`PlacesIn::World`, the smallest and largest `s32`), and gets every area with a chunk in it: around
  the beds, deaths and last positions of all players, also of those offline, and around the spawns of the
  world. When it ends with an error, nothing is known: remove no chunk then. `LIMIT` means that more than
  65,536 areas touch the rectangle, never that the list was cut short; ask for smaller rectangles.
  `unread_players` is the number of player files the server cannot read, wherever the rectangle is. The homes
  of these players are missing, so show the number before somebody confirms a removal. `poi_places`, for lit
  portals and lodestones, works everywhere too.
- **Data packs:** `begin_check_packs` and `reload_packs` need `data.packs`. A plugin names a pack by its
  id (`file/my-pack`); a path (`PackChange::EnableFile`) answers `UNSUPPORTED`. A check returns at once
  and tells the plugin the problems later, so it works everywhere and neither the plugin nor the server
  waits for it. It needs a server with `soulshale.data` 1.15. One check runs at a time, a second one
  gets `LIMIT`. `check_packs`, which waits, answers `UNSUPPORTED`. `reload_packs` answers `LIMIT` while
  4 reloads have not ended. `PackChange::EnableAt` turns a pack on right before or after another one, named by
  its id too (`BEFORE`, `AFTER` and `beside` in `soulshale.data` 1.15; without the Rust or C SDK through
  `reload-packs-with-beside` and `begin-check-packs-with-beside`).
- **Pushing players:** `PUSHED_ON_SERVER` and `PUSHED_ON_CLIENT` (`set_pushed_on_server` and
  `set_pushed_on_client` in Rust, `soulshale.entities` 1.39) are each plugin's own say, as for a native
  plugin: 1 takes back only the plugin's own 0, and the say ends when the plugin is turned off, reloaded or
  crashes. It stays while the plugin is paused with `/wasm disable`, and after a crash of a plugin with
  `cancel-on-crash` until that one starts again.
- **Profiles and skins:** look them up with `begin_lookup_profile` (`OfflinePlayer::begin_lookup` and
  `begin_profile` in Rust). It returns at once, works everywhere and gives the profile to the plugin
  later. `lookup_profile` waits for Mojang, for up to 10 seconds, and the plugin is busy meanwhile: when
  a player leaves or a mob dies then and the plugin listens to it, [the whole server
  waits](#while-a-background-task-runs). Both need no right. The new one needs a server with
  `soulshale.players` 1.38; on older ones it answers `UNSUPPORTED`. At most 32 lookups of a plugin run
  or wait at once, the next one gets `LIMIT`.
- **`enable` and `disable`** hold every world, as those of a native plugin with
  `EXCLUSIVE_LIFECYCLE`. So `save_now` works there, also with `flush`: when the server stops, when the
  plugin is reloaded and when it is turned off. In layers up to 0.1.6 it answers
  `WRONG_OWNER` there: keep your own notes until `last_save` of the world is later than your work.
- **After the last save:** what a plugin asks for with `after_last_save` (`soulshale_plugin::server` in
  Rust, `after-last-save` in the other SDKs, `soulshale.lifecycle` 1.4) runs when the server has saved
  everything at a stop, after `disable`. The plugin can log and write to its own folder then. With the
  capability `players.offline` it can also read the final state of a player (`saved_data` and
  `saved_record`), on a server with `soulshale.lifecycle` 1.5 and a layer after 0.1.9. All
  WebAssembly plugins together have 9 seconds and run one after another; the console names one that takes
  longer than its share. A plugin that crashed gets no call, also when it
  crashed in `disable`.
- **Stored values:** a key without a namespace (`points`) gets the id of your plugin, everywhere. In
  layers up to 0.1.6 the values and attribute modifiers of entities and block entities got the
  layer's name in `enable` and `disable` (`wasm:points`): your tasks and events did not find them, and
  plugins shared them. Now your plugin gets such a value under its own name when it first asks for it
  in `enable` or `disable`. The old one stays where it is, for the other plugins that used it.
- **Functions of other plugins:** restricted ones answer `DENIED` until the owner of the server
  allows them ([Offer and call functions](#offer-and-call-functions)).
- **Fields a later server added to a record** are not in the records of the Go, C# and Java
  SDKs: a record keeps the shape it was released with, so plugins keep loading without a
  rebuild. Functions of their own give these fields
  ([Fields added later](#fields-added-later)). In Rust and C they are in the record as in a
  native plugin. These are missing everywhere, since they serve only functions a WebAssembly
  plugin does not have: `answer` of a command's sender, `ServerCommandEvent` and
  `UnknownCommandEvent`; and in Rust and C `changed` of `PhysicsBatchEvent` is null.
- **Re-entry:** while the plugin runs on a thread, a callback of it on the same thread does not
  run. An event it causes itself is skipped. A placeholder of its own stays in the text as it is
  written. A command of its own that it runs with `run_command` fails (`successes` is 0), and the
  sender gets a message. Every other callback that has to answer something, such as an economy or
  protection provider, answers `ERROR`. Call your own function directly instead.
- **Placeholders and groups without a player:** in the raw callbacks of the Go, C# and Java SDKs the
  player's UUID is then all zeros; in Rust it is `None` and in C null, as in a native plugin. A
  plugin built with an SDK before this is not asked without a player.
- **Freed data:** the data of an ended task or removed handler is freed when the plugin is not
  running, at the latest after its next callback, so not always at once.
- **Events the plugin cannot decide:** in rare cases a handler waits for something that itself
  waits for another event of the plugin (a third thread changes the world the handler lent while
  it waits). That event is cancelled, as nobody could ask the plugin. The console says so once;
  `/wasm info` counts them as "refused".
- **Threads:** a plugin has no threads of its own. Its calls run one at a time, in every world. When
  several threads want to call it, the ticks go first; a background task waits at most about half a
  second longer for that. A background task that waits holds up only its own plugin
  ([more](#while-a-background-task-runs)). `run_concurrent` runs a task as `run_async` does here: it
  cannot run beside the plugin's other calls, since they share one memory. `no_wait` of
  `soulshale.interop` is for threads of a plugin's own and answers `UNSUPPORTED`; `must_not_wait` works. With `threading = "per-owner"`, it gets one instance per world (and one
  for the server), which run in parallel. Each instance runs `load` and `enable` once. Registrations
  are made by the first; the others see the same results. Keep state that worlds share outside the
  plugin (files, the server's data). Register commands in `load`: one that `ctx.command` adds later
  belongs to the instance that added it and does nothing in the other worlds. A function of another
  plugin you call in `enable` runs once for each instance: do not give money there.

### The lines of the console

`event::ServerLog` (`SERVER_LOG`) brings what the console shows, in batches, as for
[native plugins](https://github.com/hthoene/soulshale/blob/dev/docs/plugins-events.md#the-consoles-lines).
It needs `server.log`, which you must approve. Two kinds of lines need one more capability. Without it
the layer leaves them out, and the console says once what is missing:

| Lines | Capability |
| --- | --- |
| The server's lines about issued commands, which may hold passwords players typed | `commands.watch` |
| Lines with an IP address | `players.addresses` |

- Lines about `/wasm` never come, whatever the plugin may do.
- A line that is left out is a gap in `seq` and does not count in `dropped`.
- Other lines may hold private data too: every plugin prints what it likes.
- While the plugin runs a background task, the lines wait, also those for other plugins. The server
  counts what does not fit meanwhile.

### A line for the console only

`server::show_on_console(text, log)` shows `text` on the console and writes `log` to the log file, as
for [native plugins](https://github.com/hthoene/soulshale/blob/dev/docs/plugins-events.md#show-something-only-on-the-console).
It needs no capability, like logging: the text for the log is required and stands there with the
plugin's id. Each call counts as a line of the plugin's log (`log-lines`). Over the limit it answers
`LIMIT` and shows nothing.

### Performance reports

`server::report(kind)` gives the reports of `/soulshale lag`, `profile` and `memory` as JSON, as for
[native plugins](https://github.com/hthoene/soulshale/blob/dev/docs/plugins-items.md#performance-reports-as-data).
It needs no capability: it only reads figures of the server and never starts a measurement.

### Commands typed at the console

RCON, scheduled tasks, functions and other plugins run commands as the console too. A command that
only somebody at the server console may use asks whether the line was typed there. No capability is
needed:

| SDK | In the command |
| --- | --- |
| Rust | `inv.attended() == Some(true)` |
| Go | `inv.TypedAtConsole()` |
| C# | `invocation.TypedAtConsole` |
| Java | `invocation.typedAtConsole()` |
| C and C++ | `invocation->sender->typed == SOUL_TYPED_YES` |

In Rust `attended()` is `None` on a server that does not tell yet; the others say no then. The event
of a console command (`SERVER_COMMAND`, with `commands.watch`) has the same field:
`e.attended()` in Rust, the function `server-command-event-typed` in the other SDKs. What counts as
typed stands in
[Only from the console](https://github.com/hthoene/soulshale/blob/dev/docs/plugins-commands.md#only-from-the-console).

### Fields added later

Some records got new fields after plugins were built with them, for example `handshake_host` of a
login: the host name exactly as the client sent it.

In Rust and C, read them like every other field:

```rust
load.on::<event::PlayerLogin>().handle(|_, _, e| {
    if e.handshake_host().split(':').next() != Some("vip.example.org") {
        e.cancel();
    }
    Ok(())
})?;
```

In the other SDKs, a function answers the field while the handler runs:

| SDK | The host name of the login being handled |
| --- | --- |
| Go | `host, err := soulshale.Check(soulshale_guest_later_fields.LoginEventHandshakeHost())` |
| C# | `var host = GuestLaterFields.LoginEventHandshakeHost();` |
| Java | `String host = GuestLaterFields.loginEventHandshakeHost();` |

- The function's name is the record and the field. A field a handler may change also has a
  function that starts with `set`, such as `SetPlayerDeathEventNewLevel` in Go and C#.
- The functions work only in a handler of that event. Anywhere else they fail with
  `WRONG_PHASE`; they never answer the field of another event.
- Functions that list records have a variant with the new fields: `info-with-uid` of
  `soulshale:worlds` lists the same worlds as `info`, each with its `uid`; there are also
  `client-with-handshake-host` of `soulshale:players` and `server-commands-with-owner` of
  `soulshale:commands`.
- Functions that take records have such a variant too: `open-menu-with-placeless` of
  `soulshale:inventories` is `open-menu` with the new field as one more parameter.
- They need no approval beyond what the event or the list needs already.
- `PLAYER_CONNECTION_CLOSE` also comes for a login that ended before the player joined, with
  `joined` false. Only a plugin that reads `joined` gets it then: any other one could take it for a
  player who left. In Rust and C, a plugin built with an SDK that has the field gets it always, so
  look at `joined` first.
- The client chooses the host name it sends. Compare it, but do not take it as proof of who the
  player is.

A plugin that uses such a field needs a layer that has it. An older layer refuses to load the
plugin and its log names what is missing.

### Writing an SDK for another language

Guests build against the WIT in `crates/guest/wit/`; the Go, C# and Java SDKs show how. Four things are not plain
WIT:

- A callback answers a status code (`s32`, 0 for OK); on a failure the layer calls
  `last-error` for the reason.
- A handler that changed its event record passes the record to its `changed-…` function of
  `event-changes` before it returns.
- Records never grow. A field the server adds later gets functions in `later-fields` (`x-y` and,
  where a handler may change it, `set-x-y`), and a function that lists or takes the record gets a variant
  `…-with-<field>`.
- Event records with strings, bytes or lists arrive **packed**, as one `list<u8>`: the fields
  in order, little-endian; numbers as their WIT type, `bool` as one byte, handles as `u64`,
  out slots as `u32`; strings and bytes as a `u32` length and the bytes; lists as a `u32`
  count and the elements; records as their fields. The record's `size` field is not sent.
  A block of at most 104 bytes comes through `on-packed-inline` instead, as the first `len`
  bytes of 13 little-endian `u64` parameters (no allocation in the guest); `head` holds the
  callback index and the record's number (its place among the `on-…-event` functions).
  `on-packed-inline` is optional: without it, every packed record comes as a `list<u8>`
  (the Go SDK has none, since Go cannot export a function with that many parameters).

`soulshale-wasm-gen` writes what the binding generators cannot know for the Go and C# SDKs:
the callback exports behind the callback table, unpacking and change checks of the event
records, a subscribe function per event kind and the constants. For Java, which has no binding
generator for components, it writes the bindings as well (the canonical ABI over TeaVM's
`@Import`, `@Export` and `Address`).

### Performance

A call from a plugin into the server costs a few tens of nanoseconds more than a native
call. Delivering an event to a plugin costs a few hundred nanoseconds, more for each string
or list in it. Events reach a plugin only when it subscribed to them, so a plugin pays only
for what it listens to. Code inside the plugin runs at about 60 to 80 percent of native
speed.
