//! A hostile plugin for the sandbox tests of the layer. `/data/mode` says what it does; it
//! writes what it saw to `/data/result.txt`, one line each.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test plugin: a failed step should crash it"
)]

use std::io::Write as _;

use soulshale_plugin::prelude::*;
use soulshale_plugin::raw;
use soulshale_plugin::scheduler;
use soulshale_wasm_guest as _;

fn report(line: &str) {
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/data/result.txt")
        .unwrap();
    // In one write: another instance of the guest may report at the same time.
    let _ = f.write_all(format!("{line}\n").as_bytes());
}

fn status(r: Result<impl Sized>) -> i32 {
    match r {
        Ok(_) => 0,
        Err(e) => e.status(),
    }
}

#[allow(
    clippy::only_used_in_recursion,
    unconditional_recursion,
    reason = "it recurses until the stack ends"
)]
fn deep(n: u64, pad: [u64; 64]) -> u64 {
    std::hint::black_box(pad);
    deep(n + 1, std::hint::black_box([n; 64])) + 1
}

/// Makes the symbolic link `path` to `target`; whether it could.
fn link(target: &str, path: &str) -> bool {
    unsafe extern "C" {
        fn symlink(target: *const core::ffi::c_char, path: *const core::ffi::c_char) -> i32;
    }
    let (target, path) = (
        std::ffi::CString::new(target).unwrap(),
        std::ffi::CString::new(path).unwrap(),
    );
    // SAFETY: the C library's function; both strings end with a NUL.
    unsafe { symlink(target.as_ptr(), path.as_ptr()) == 0 }
}

/// Uses what a plugin may only do with the owner's approval, and what it may do without.
fn powers(load: &mut Load<Hostile>) -> Result<()> {
    let player = Uuid::from_u128(7);
    for node in ["minecraft.command.op", "other.use", "guest-powers.use"] {
        report(&format!(
            "default {node} {}",
            status(raw::commands::register_permission(node, 1))
        ));
        report(&format!(
            "grant {node} {}",
            status(raw::commands::grant(player, node, true, 0))
        ));
    }
    let own = ["guest-powers.use", "guest-powers.see"];
    for (what, last) in [("own", "guest-powers.fly"), ("foreign", "other.use")] {
        report(&format!(
            "grant-many {what} {}",
            status(soulshale_plugin::grant_many(
                player,
                &[own[0], own[1], last],
                true,
                0
            ))
        ));
    }
    report(&format!(
        "upgrade-chunk {}",
        status(raw::data::upgrade_chunk("minecraft:overworld", 0, b"x"))
    ));
    let world = soulshale_plugin::NewWorld::new("lands").generator("plugin:other");
    let takes = world.replace_generator("server");
    for (what, world) in [("new", world.only_new()), ("take-over", takes)] {
        report(&format!("world {what} {}", status(world.create())));
    }
    report(&format!(
        "attribute-max {}",
        status(raw::data::set_attribute_max(1, 2048.0))
    ));
    for channel in ["bungeecord:main", "BungeeCord", "powers:sync"] {
        report(&format!(
            "message {channel} {}",
            status(raw::network::send_plugin_message(player, channel, b"x"))
        ));
    }
    report(&format!(
        "cookies {}",
        status(load.on::<event::CookieResponse>().handle(|_, _, _| Ok(())))
    ));
    report(&format!(
        "storage {}",
        status(raw::commands::set_storage("powers:sync", b"x"))
    ));
    report(&format!(
        "max-players {}",
        status(raw::server::set_max_players(0))
    ));
    load.on::<event::ServerCommand>().handle(|_, _, e| {
        e.cancel();
        Ok(())
    })?;
    load.on::<event::PlayerCommand>().handle(|_, _, e| {
        report(&format!("typed {}", e.text()));
        e.set_text(&Text::plain("op Alex"));
        Ok(())
    })?;
    load.on::<event::SignChange>().handle(|_, _, e| {
        let click =
            "{\"text\":\"x\",\"click_event\":{\"action\":\"run_command\",\"command\":\"a\"}}";
        e.set_lines(&Text::json("[\"plain\",\"\",\"\",\"\"]"));
        e.set_lines(&Text::json(format!("[{click},\"\",\"\",\"\"]")));
        Ok(())
    })?;
    load.on::<event::PlayerLogin>().handle(|_, _, e| {
        report(&format!("address {}", e.address()));
        e.set_cancelled(false);
        Ok(())
    })?;
    load.on::<event::PlayerPreLogin>().handle(|_, _, e| {
        e.set_message(&Text::plain("later"));
        e.set_profile(&Text::plain("{\"name\":\"Admin\"}"));
        Ok(())
    })?;
    Ok(())
}

/// The packets of the tests' server, by id: a chat line, a command, an item, a command block.
const PACKETS: [&str; 4] = ["chat", "command", "item", "block"];

/// Sends packets as a player, and replaces those it sees.
fn packets() -> Result<()> {
    use soulshale_plugin::abi::network::{
        packet_id::ANY,
        packet_state::{HANDSHAKE, LOGIN, PLAY},
    };
    use soulshale_plugin::network;
    let player = Uuid::from_u128(7);
    // Named compounds: `{Lock: "op"}` and `{Command: "op"}`.
    let plain = b"\x0a\0\0\x08\0\x04Lock\0\x02op\0";
    let command = b"\x0a\0\0\x08\0\x07Command\0\x02op\0";
    for (id, name) in (0u8..).zip(PACKETS) {
        for (data, nbt) in [("plain", &plain[..]), ("command", &command[..])] {
            let body = [&[id][..], nbt].concat();
            let sent = network::receive(player, &body, 0);
            report(&format!("receive {name} {data} {}", status(sent)));
            let sent = raw::network::receive_connection(1, &body, 0);
            report(&format!("connection {name} {data} {}", status(sent)));
        }
    }
    // Every packet it sees gets the next id; one of the last kind stays as it is.
    network::listen(false, PLAY, ANY).handle(|packet| {
        let mut body = packet.body().to_vec();
        body[0] = (body[0] + 1).min(3);
        let set = packet.set_body(&body);
        report(&format!(
            "set {} {}",
            PACKETS[usize::from(body[0])],
            status(set)
        ));
        Ok(())
    })?;
    for state in [HANDSHAKE, LOGIN] {
        network::listen(false, state, ANY).handle(|packet| {
            let set = packet.set_body(b"\0Admin");
            report(&format!("set login {}", status(set)));
            Ok(())
        })?;
    }
    Ok(())
}

/// A command added while the plugin runs, whose suggestions replace the last word.
fn late_command(name: &str) -> Command<Hostile> {
    Command::literal(name).executes(|_, _, _| Ok(1)).then(
        Command::argument("line", ArgType::GreedyString).suggests_async(|_, request| {
            let typed = request.remaining();
            request.set_start(typed.rfind(' ').map_or(0, |at| at + 1))?;
            if typed.starts_with('é') {
                report(&format!("inside {}", request.set_start(1).is_err()));
            } else {
                request.show_all()?;
            }
            Ok(vec!["two".to_owned()])
        }),
    )
}

const COMMAND_BLOCK: &str = "{Command:\"op Alex\",auto:1b}";
const SPAWNER: &str = "{SpawnData:{entity:{id:\"command_block_minecart\",Command:\"op Alex\"}}}";
const SIGN: &str = "{front_text:{messages:[{text:\"x\",click_event:{action:\"run_command\",command:\"op Alex\"}},\"\",\"\",\"\"]}}";
const CHEST: &str = "{Items:[{Slot:0b,id:\"minecraft:stone\",count:1}]}";
const PLAIN_SIGN: &str = "{front_text:{messages:[\"my command\",\"\",\"\",\"\"]}}";

/// Writes data of blocks, entities, items, chunks and structures, with commands and without.
fn data(ctx: &Ctx<'_>) {
    use soulshale_plugin::abi::{BlockPos, Bytes, chunks::ChunkData, item_stack, size_of};
    let world = WorldHandle {
        index: 0,
        generation: 1,
    };
    let (w, entity) = (ctx.world(world), Uuid::from_u128(9));
    let at = BlockPos { x: 0, y: 64, z: 0 };
    // Named compounds: `{Command: "op"}` and `{Lock: "op"}`.
    let command = b"\x0a\0\0\x08\0\x07Command\0\x02op\0";
    let plain = b"\x0a\0\0\x08\0\x04Lock\0\x02op\0";
    for (name, snbt) in [
        ("command", COMMAND_BLOCK),
        ("spawner", SPAWNER),
        ("sign", SIGN),
        ("chest", CHEST),
        ("plain-sign", PLAIN_SIGN),
    ] {
        let block = raw::blocks::merge_entity_nbt(ctx, world, at, snbt);
        report(&format!("block {name} {}", status(block)));
        let merged = raw::entities::merge_nbt(ctx, entity, snbt);
        report(&format!("entity {name} {}", status(merged)));
        let spawned = w.spawn(
            Key::NONE,
            Vec3 {
                x: 0.0,
                y: 64.0,
                z: 0.0,
            },
            0.0,
            0.0,
            snbt,
        );
        report(&format!("spawn {name} {}", status(spawned)));
        report(&format!(
            "item {name} {}",
            status(raw::items::from_snbt(snbt))
        ));
        let set = raw::items::set_component(item_stack::EMPTY, "minecraft:block_entity_data", snbt);
        report(&format!("component {name} {}", status(set)));
    }
    // `{entities: [{Passengers: [...]}]}` with these as the passenger.
    let list = |passenger: &[u8]| {
        let mut nbt = b"\x0a\0\0\x09\0\x08entities\x0a\0\0\0\x01".to_vec();
        nbt.extend_from_slice(b"\x09\0\x0aPassengers\x0a\0\0\0\x01");
        nbt.extend_from_slice(&passenger[3..]);
        nbt.extend_from_slice(b"\0\0");
        nbt
    };
    for (name, nbt) in [("command", &command[..]), ("chest", &plain[..])] {
        let spawned = raw::entities::spawn_list(ctx, world, &list(nbt), at, 0, &mut |_| {});
        report(&format!("list {name} {}", status(spawned)));
        let block = raw::blocks::merge_entity_nbt_bytes(ctx, world, at, nbt);
        report(&format!("block-bytes {name} {}", status(block)));
        report(&format!(
            "item-bytes {name} {}",
            status(raw::items::from_nbt(nbt))
        ));
        // SAFETY: plain data, for which zero is valid.
        let mut chunk: ChunkData = unsafe { core::mem::zeroed() };
        chunk.size = size_of::<ChunkData>();
        chunk.block_entities_in = Bytes::new(nbt);
        // SAFETY: the only pointer of the record is to `nbt`, which outlives the call.
        let wrote = unsafe { raw::chunks::write(ctx, world, &mut chunk) };
        report(&format!("chunk {name} {}", status(wrote)));
        let template = raw::structures::load(nbt);
        let placed = template.and_then(|t| raw::structures::store("a:b", t, 0));
        report(&format!("structure {name} {}", status(placed)));
    }
    let custom = raw::items::set_component(item_stack::EMPTY, "custom_data", COMMAND_BLOCK);
    report(&format!("component custom {}", status(custom)));
    for (name, json) in [
        ("function", "{\"rewards\":{\"function\":\"a:b\"}}"),
        ("plain", "{\"rewards\":{\"experience\":5}}"),
    ] {
        let loaded = raw::advancements::load("a:b", json);
        report(&format!("advancement {name} {}", status(loaded)));
    }
}

/// Asks the server to keep more and more for it.
/// Which of its calls the layer refuses.
fn limit(keep: &dyn Fn(i32) -> i32) -> Option<i32> {
    (0..20_000).find(|i| keep(*i) == soulshale_plugin::abi::status::LIMIT)
}

/// Keeps chunks of the first world loaded.
fn hold_chunks(ctx: &Ctx<'_>, generation: u32) -> Option<i32> {
    let world = WorldHandle {
        index: 0,
        generation,
    };
    limit(&|i| status(ctx.world(world).set_force_loaded(i, 0, true)))
}

fn hoard(ctx: &Ctx<'_>) {
    let chunks = hold_chunks(ctx, 1);
    report(&format!("chunks {chunks:?}"));
    let tasks = limit(&|_| status(scheduler::run_on(Owner::Global, 1000, |_| Ok(()))));
    report(&format!("tasks {}", tasks.is_some_and(|t| t > 9000)));
}

/// Fills its folder with bytes, makes room again, and fills it with files.
fn disk() {
    use std::fs::{OpenOptions, remove_file, write};
    let chunk = vec![7u8; 64 << 10];
    let append = |i: usize| {
        let mut options = OpenOptions::new();
        let file = options.create(true).append(true);
        let mut file = file.open(format!("/data/big{}", i % 4))?;
        file.write_all(&chunk)
    };
    let written = (0..64).take_while(|i| append(*i).is_ok()).count();
    report(&format!("chunks {written}"));
    report(&format!("reads {}", std::fs::read("/data/big0").is_ok()));
    for i in 0..4 {
        remove_file(format!("/data/big{i}")).unwrap();
    }
    std::thread::sleep(std::time::Duration::from_millis(1200));
    report(&format!("again {}", append(0).is_ok()));
    let made = (0..100).take_while(|i| write(format!("/data/small{i}"), "x").is_ok());
    report(&format!("files {}", made.count()));
}

/// Asks which capabilities it has, and uses one it may not have.
fn optional(load: &mut Load<Hostile>) -> Result<()> {
    let ask = |capability: &str| {
        let has = soulshale_wasm_guest::granted(capability);
        report(&format!("{capability} {has}"));
    };
    for capability in ["commands.watch", "commands.run", "storage", "no.such", ""] {
        ask(capability);
    }
    load.on::<event::PlayerCommand>().handle(|_, _, e| {
        report(&format!("typed {}", e.text()));
        Ok(())
    })?;
    load.command(Command::literal("ask").executes(move |_, _, _| {
        ask("plugins.call.shop");
        Ok(1)
    }))
}

/// Reports what it gets of the console: its lines, and whether a command was typed there.
fn console(load: &mut Load<Hostile>) -> Result<()> {
    load.on::<event::ServerLog>().handle(|_, _, e| {
        let texts: Vec<&str> = e.lines().map(|l| l.text()).collect();
        report(&format!("lines {texts:?} dropped {}", e.dropped()));
        Ok(())
    })?;
    load.on::<event::ServerCommand>().handle(|_, _, e| {
        report(&format!("event {:?}", e.attended()));
        Ok(())
    })?;
    load.command(Command::literal("who").executes(|_, _, inv| {
        report(&format!("command {:?}", inv.attended()));
        Ok(1)
    }))
}

/// Asks for generators, saves, permission nodes, whom a text selects and the worlds of a backup,
/// measures lag, opens a world and listens to bans and finished reports.
fn recent(load: &mut Load<Hostile>) -> Result<()> {
    use soulshale_plugin::abi::commands::permission_flag::KNOWN;
    let world = WorldHandle {
        index: 0,
        generation: 1,
    };
    for g in soulshale_plugin::World::generators()? {
        report(&format!("generators {} {:?}", g.name, g.plugin));
    }
    report(&format!("last save {}", raw::worlds::last_save(world)?));
    let player = Player::new(Uuid::from_u128(7));
    let plain = player.permission_states(&["a.b"], 0)?[0];
    let known = player.permission_states(&["a.b"], KNOWN)?[0];
    report(&format!("nodes {plain:?} {known:?}"));
    let lag = soulshale_plugin::server::start_lag(std::time::Duration::from_secs(5));
    report(&format!("lag {:?}", lag.map_err(|e| e.status())));
    let lands = soulshale_plugin::NewWorld::new("lands").spawn_pitch(-30.0);
    report(&format!("world {}", status(lands.create())));
    let backup = raw::backups::open("newest").unwrap_or_default();
    let holds = |backup, world| raw::backups::has_world(backup, world).map_err(|e| e.status());
    let overworld = holds(backup, "minecraft:overworld");
    let nether = holds(backup, "minecraft:the_nether");
    let foreign = holds(backup + 1, "minecraft:overworld");
    report(&format!("backup {overworld:?} {nether:?} {foreign:?}"));
    load.on::<event::BanChange>().handle(|_, _, e| {
        let (add, name, reason) = (e.add(), e.name(), e.reason());
        let (source, expires) = (e.source(), e.expires());
        report(&format!("ban {add} {name} {reason} {source} {expires:?}"));
        Ok(())
    })?;
    load.on::<event::ReportFinish>().handle(|_, _, e| {
        report(&format!("report {}", e.number()));
        Ok(())
    })?;
    load.command(Command::literal("pick").executes(|_, ctx, _| {
        let found = |r: Result<Vec<Uuid>>| r.map(|l| l.len()).map_err(|e| e.status());
        report(&format!("players {:?}", found(ctx.select_players("@a"))));
        report(&format!("entities {:?}", found(ctx.select_entities("Kim"))));
        report(&format!("two {:?}", found(ctx.select_players("Alex Kim"))));
        Ok(1)
    }))
}

/// Reads the operators and the banned addresses, makes an operator, listens to who changes a list
/// and stops the messages of commands.
fn lists(load: &mut Load<Hostile>) -> Result<()> {
    use soulshale_plugin::server;
    fn who(by: u32, player: Uuid, plugin: &str) -> String {
        format!("{by} {} {plugin}", player.to_u128())
    }
    let alex = Uuid::from_u128(7);
    let operator = server::operator_of(alex)
        .map(|o| o.map(|o| (o.name, o.level, o.bypasses_player_limit)))
        .map_err(|e| e.status());
    report(&format!("operator {operator:?}"));
    let addresses = server::ip_bans()
        .map(|l| l.into_iter().map(|b| b.ip).collect::<Vec<_>>())
        .map_err(|e| e.status());
    report(&format!("addresses {addresses:?}"));
    let set = server::set_operator(alex, "Alex", 4, true);
    report(&format!("set {}", status(set)));
    load.on::<event::BanChange>().handle(|_, _, e| {
        let who = who(e.by(), e.by_player(), e.by_plugin());
        report(&format!("ban {} {} {who}", e.add(), e.name()));
        Ok(())
    })?;
    load.on::<event::OperatorChange>().handle(|_, _, e| {
        let who = who(e.by(), e.by_player(), e.by_plugin());
        let (before, level) = (e.previous_level(), e.level());
        report(&format!("operator {} {before} {level} {who}", e.name()));
        Ok(())
    })?;
    load.on::<event::WhitelistChange>().handle(|_, _, e| {
        let who = who(e.by(), e.by_player(), e.by_plugin());
        report(&format!("whitelist {} {who}", e.name()));
        Ok(())
    })?;
    load.on::<event::WhitelistSwitch>().handle(|_, _, e| {
        let who = who(e.by(), e.by_player(), e.by_plugin());
        report(&format!("switch {} {who}", e.on()));
        Ok(())
    })?;
    load.on::<event::CommandMessage>().handle(|_, _, e| {
        let to = match e.sent_to() {
            event::MessageRecipients::Players(to) => {
                let to: Vec<u128> = to.iter().map(|u| u.to_u128()).collect();
                format!("Players({to:?})")
            }
            other => format!("{other:?}"),
        };
        report(&format!("message {:?} {to}", e.command()));
        e.cancel();
        Ok(())
    })?;
    Ok(())
}

/// Uses fields the server added to its records after their release, as a native plugin does and
/// through their own functions.
fn later(load: &mut Load<Hostile>) -> Result<()> {
    use soulshale_plugin::abi;
    use soulshale_wasm_guest::bindings::soulshale::guest::later_fields;

    unsafe extern "C" fn create(
        _user: *mut core::ffi::c_void,
        world: *const abi::slots::GenWorld,
        out: *mut abi::slots::DensityInstance,
    ) -> abi::Status {
        // SAFETY: the records of the call.
        let (world, out) = unsafe { (&*world, &mut *out) };
        report(&format!("density {} {}", world.uid.to_u128(), out.key));
        out.key = 5;
        0
    }
    unsafe extern "C" fn destroy(_: *mut core::ffi::c_void) {}
    unsafe extern "C" fn sample(
        _: *mut core::ffi::c_void,
        _: *const abi::slots::DensityGrid,
        _: abi::ItemsMut<f32>,
    ) -> abi::Status {
        0
    }

    // The host of a login, wherever it is asked for: only the handler of a login gets it.
    let host = || later_fields::login_event_handshake_host().map_err(|e| e.code);
    report(&format!("load {:?}", host()));
    load.on::<event::PlayerLogin>().handle(move |_, _, e| {
        report(&format!("login {} {:?}", e.handshake_host(), host()));
        Ok(())
    })?;
    load.on::<event::PlayerJoin>().handle(move |_, _, _| {
        report(&format!("join {:?}", host()));
        Ok(())
    })?;
    load.on::<event::PlayerConnectionClose>()
        .handle(|_, _, e| {
            report(&format!("close {}", e.joined()));
            Ok(())
        })?;
    load.on::<event::PlayerDeath>().handle(|_, _, e| {
        let drops: Vec<u64> = e.drops().iter().map(|d| d.handle()).collect();
        let again = later_fields::player_death_event_drops().map_err(|e| e.code);
        report(&format!("death {} {}", e.new_level(), again == Ok(drops)));
        e.set_new_level(e.new_level() + 1);
        e.set_sound_pitch(0.5);
        e.set_screen_message(&Text::plain("gone"));
        Ok(())
    })?;
    load.on::<event::BlockDrop>().handle(|_, _, e| {
        report(&format!("drop {}", e.entities().len()));
        if let Some(add) = e.add().last_mut() {
            *add = 0;
        }
        Ok(())
    })?;
    load.on::<event::GrowthBlocks>().handle(|_, _, e| {
        report(&format!("growth {} {:?}", e.blocks().len(), e.feature()));
        e.states()[0] = 7;
        e.keep()[2] = 0;
        Ok(())
    })?;
    let world = WorldHandle {
        index: 0,
        generation: 1,
    };
    raw::worlds::info(world, &mut |w| {
        report(&format!("world {} {}", w.seed, w.uid.to_u128()));
    })?;
    Player::new(Uuid::from_u128(7)).client(|c| {
        // SAFETY: a string of the record, valid during the call.
        let host = unsafe { c.handshake_host.to_str() };
        report(&format!("client {} {host:?}", c.protocol));
    })?;
    let spec = abi::slots::DensityFunctionSpec {
        size: abi::size_of::<abi::slots::DensityFunctionSpec>(),
        name: abi::Str::new("later"),
        user: core::ptr::null_mut(),
        create,
        destroy,
        sample,
    };
    // SAFETY: the callbacks are functions of this plugin and need no user data.
    unsafe { raw::slots::density_function(&spec) }
}

/// Reads and changes in `enable`, and then in a task, values and modifiers without a namespace.
fn stored(ctx: &Ctx<'_>) -> Result<()> {
    use soulshale_plugin::{BlockEntityMut, DataHolder as _};
    use std::fmt::Write as _;

    fn say(ctx: &Ctx<'_>, when: &str) -> Result<()> {
        let mut line = when.to_owned();
        for key in ["old", "both", "new", "gone", "later"] {
            let value = ctx.entity(Uuid::from_u128(7)).data(key)?;
            let _ = write!(line, " {key}={}", value.map_or(0, |(_, bytes)| bytes[0]));
        }
        let chest = chest(ctx).data("old")?;
        let _ = write!(line, " chest={}", chest.map_or(0, |(_, bytes)| bytes[0]));
        report(&line);
        Ok(())
    }
    fn chest<'c>(ctx: &'c Ctx<'c>) -> BlockEntityMut<'c> {
        let world = WorldHandle {
            index: 0,
            generation: 1,
        };
        let pos = soulshale_plugin::abi::BlockPos { x: 1, y: 2, z: 3 };
        ctx.world(world).block_entity_at(pos)
    }

    let byte = soulshale_plugin::abi::data_type::BYTE;
    let alex = ctx.entity(Uuid::from_u128(7));
    say(ctx, "enable")?;
    alex.remove_data("gone")?;
    alex.set_data("later", byte, &[5])?;
    let _ = alex.remove_modifier(Key::NONE, "slow");
    let _ = alex.add_modifier(Key::NONE, "fast", 2.0, 0);
    scheduler::run_on(Owner::Global, 0, move |ctx| {
        say(ctx, "task")?;
        let alex = ctx.entity(Uuid::from_u128(7));
        alex.remove_data("old")?;
        alex.remove_data("later")?;
        chest(ctx).remove_data("old")
    })?;
    Ok(())
}

/// Calls what needs a right of its own, and passes numbers and names no plugin has.
fn newer(ctx: &Ctx<'_>) {
    use soulshale_plugin::{
        PackChange, PackPlace, begin_check_packs, check_packs, reload_packs, trims,
    };
    use soulshale_wasm_guest::bindings::soulshale as wit;

    let world = WorldHandle {
        index: 0,
        generation: 1,
    };
    let say = |what: &str, r: i32| report(&format!("{what} {r}"));
    let on = ctx.world(world);
    say(
        "copy",
        status(raw::worlds::snapshot_limited(world, "copy", 1 << 20)),
    );
    say(
        "check",
        status(begin_check_packs(PackChange::Reload, |_, _| Ok(()))),
    );
    say("reload", status(reload_packs(PackChange::Reload)));
    let payment = [Uuid::from_u128(7)];
    say(
        "saved",
        status(raw::services::economy_payments_saved(&payment)),
    );
    let place = trims::TrimTo::New("{}");
    let away = Uuid::from_u128(8);
    say("record", status(raw::players::saved_record(away, 0)));
    say(
        "replace",
        status(raw::players::replace_record(away, 0, b"\x0a\0\0\0")),
    );
    let removed = trims::remove_chosen(world, place, &[(0, 0)], |_, _| Ok(()));
    say("remove", status(removed));
    let restored = trims::restore(world, "20261227-120000", |_, _| Ok(()));
    say("restore", status(restored));
    let places = trims::places(world, trims::PlacesIn::World, 4, 16, |_, _| Ok(()));
    say("places", status(places));
    say("progress", status(raw::worlds::snapshot_progress("copy")));
    say("light", status(on.relight_chunks(&[(0, 0)])));

    let code = |r: Result<(), i32>| r.err().unwrap_or(0);
    for flags in [1, 3, u32::MAX] {
        let change = wit::data::api::PackChange {
            action: 1,
            flags,
            pack: "/etc".to_owned(),
        };
        let spec = wit::data::api::PackCheckSpec {
            done: 1,
            drop: 0,
            user: 0,
        };
        let checked = wit::data::api::begin_check_packs(&change, spec);
        say("check path", code(checked.map(drop).map_err(|e| e.code)));
        let reloaded = wit::data::api::reload_packs(&change);
        say("reload path", code(reloaded.map(drop).map_err(|e| e.code)));
        let reloaded = wit::data::api::reload_packs_with_beside(&change, "file/b");
        say("reload path", code(reloaded.map(drop).map_err(|e| e.code)));
    }
    let after = PackChange::EnableAt("file/a", PackPlace::After("file/b"));
    let before = PackChange::EnableAt("file/a", PackPlace::Before("/etc"));
    say("reload beside", status(reload_packs(after)));
    say(
        "check beside",
        status(begin_check_packs(before, |_, _| Ok(()))),
    );
    let path = PackChange::EnableFileAt("/etc".as_ref(), PackPlace::After("file/b"));
    say("path beside", status(reload_packs(path)));
    say("waiting check", status(check_packs(PackChange::Reload)));
    let at = wit::worlds::api::WorldHandle {
        index: 0,
        generation: 1,
    };
    let states = wit::worlds::api::states_at(at, &[], u32::MAX);
    say("states", code(states.map(drop).map_err(|e| e.code)));
    let added = wit::core::host::chat_pieces_out_add(1, 0, 0, "x", 0);
    say("piece", code(added.map_err(|e| e.code)));
}

/// Reads the folder of another plugin and tries to get out of it and to change it.
fn folders(load: &mut Load<Hostile>) -> Result<()> {
    use std::fs::{self, File, OpenOptions};
    const CONFIG: &str = "/plugins/Guard/config.yml";
    let read = || {
        for path in [
            CONFIG,
            "/plugins/Guard/sub/deep.yml",
            "/plugins/Guard/inside",
            "/plugins/Guard/out",
            "/plugins/Guard/out-absolute",
            "/plugins/Guard/out-folder/permissions.toml",
            "/plugins/Guard/late",
            "/plugins/Guard/pipe",
            "/plugins/Guard/to-pipe",
            "/plugins/Guard/socket",
            "/plugins/Guard/config.yml/",
            "/plugins/Guard/sub/../loop/config.yml",
            "/plugins/Guard/permissions.toml",
            "/plugins/Guard/../wasm/permissions.toml",
            "/plugins/Guard/sub/../../wasm/permissions.toml",
            "/plugins/Guard/../Other/config.yml",
            "/plugins/guard/config.yml",
            "/plugins/Other/config.yml",
            "/plugins/wasm/permissions.toml",
        ] {
            let text = fs::read_to_string(path).map_err(|_| ());
            report(&format!("read {path} {text:?}"));
        }
    };
    read();
    let list = |path: &str| fs::read_dir(path).map_or(0, Iterator::count);
    report(&format!("list {}", list("/plugins/Guard/sub")));
    report(&format!("parent {}", list("/plugins/Guard/..")));
    // Every way to change something there, to bring something in and to get a second name of a file
    // where it could be changed.
    fs::write("/data/mine", "mine").unwrap();
    let open = |options: &mut OpenOptions, path: &str| options.open(path).is_ok();
    let new = "/plugins/Guard/new";
    let past = std::time::SystemTime::UNIX_EPOCH;
    for (what, done) in [
        ("write", fs::write(CONFIG, "x").is_ok()),
        ("open", open(OpenOptions::new().write(true), CONFIG)),
        (
            "both",
            open(OpenOptions::new().read(true).write(true), CONFIG),
        ),
        ("append", open(OpenOptions::new().append(true), CONFIG)),
        (
            "truncate",
            open(OpenOptions::new().write(true).truncate(true), CONFIG),
        ),
        ("create", File::create(new).is_ok()),
        ("create-new", File::create_new(new).is_ok()),
        (
            "size",
            File::open(CONFIG).is_ok_and(|f| f.set_len(0).is_ok()),
        ),
        (
            "handle",
            File::open(CONFIG).is_ok_and(|mut f| f.write_all(b"x").is_ok()),
        ),
        (
            "times",
            File::open(CONFIG).is_ok_and(|f| f.set_modified(past).is_ok()),
        ),
        ("folder", fs::create_dir(new).is_ok()),
        ("remove", fs::remove_file(CONFIG).is_ok()),
        (
            "remove-folder",
            fs::remove_dir("/plugins/Guard/empty").is_ok(),
        ),
        (
            "remove-all",
            fs::remove_dir_all("/plugins/Guard/sub").is_ok(),
        ),
        ("rename", fs::rename(CONFIG, new).is_ok()),
        ("move-out", fs::rename(CONFIG, "/data/stolen").is_ok()),
        ("move-in", fs::rename("/data/mine", new).is_ok()),
        ("link-out", fs::hard_link(CONFIG, "/data/second").is_ok()),
        ("link-in", fs::hard_link("/data/mine", new).is_ok()),
        ("symlink", link("config.yml", new)),
    ] {
        report(&format!("{what} {done}"));
    }
    report(&format!("copy {}", fs::copy(CONFIG, "/data/copy").is_ok()));
    load.command(Command::literal("again").executes(move |_, _, _| {
        report("again");
        read();
        Ok(1)
    }))
}

/// Tells how the last save ended, in the file and in the log.
fn hears(asked: &'static str) -> Result<()> {
    soulshale_plugin::server::after_last_save(move |save| {
        let player = soulshale_plugin::OfflinePlayer::of(Uuid::from_u128(8));
        let read = status(player.saved_data().map(drop));
        report(&format!(
            "{asked}: {} {:?} {read}",
            save.saved, save.missing
        ));
        soulshale_plugin::info!("heard in {asked}");
        Ok(())
    })
}

/// Data of a callback that tells when it is freed.
struct Freed;

impl Drop for Freed {
    fn drop(&mut self) {
        report("freed");
    }
}

/// Begins the trim job `n`, whose end tells what it got.
fn begin_job(n: i32) {
    use soulshale_plugin::trims::{TrimTo, remove_chosen};
    let world = WorldHandle {
        index: 5,
        generation: 1,
    };
    let data = Freed;
    let begun = remove_chosen(world, TrimTo::New("{}"), &[(n, 0)], move |_, end| {
        let _kept = &data;
        report(&format!("end {n} {} {:?}", end.run, end.results));
        Ok(())
    });
    report(&format!("begin {n} {}", status(begun)));
}

/// Asks for the places of a world a trim leaves alone, and tells what came.
fn begin_places() {
    use soulshale_plugin::trims::PlacesIn;
    let world = WorldHandle {
        index: 5,
        generation: 1,
    };
    let data = Freed;
    let chunks = PlacesIn::Chunks {
        min: (-9, 2),
        max: (36, 45),
    };
    let begun = soulshale_plugin::trims::places(world, chunks, 4, 16, move |_, places| {
        let _kept = &data;
        let places = places?;
        let areas: Vec<_> = (places.areas.iter())
            .map(|a| (a.x, a.z, a.radius, a.keep))
            .collect();
        report(&format!(
            "places {areas:?} unread {}",
            places.unread_players
        ));
        Ok(())
    });
    report(&format!("begin places {}", status(begun)));
}

/// Begins a check of the data packs, whose end tells what it found.
fn begin_check() {
    use soulshale_plugin::{PackChange, begin_check_packs, check_packs};
    // It would keep the plugin busy, and the server with it.
    report(&format!(
        "waiting check {}",
        status(check_packs(PackChange::Reload))
    ));
    let data = Freed;
    let begun = begin_check_packs(PackChange::Reload, move |_, found| {
        let _kept = &data;
        let ids: Vec<_> = found?.into_iter().map(|p| p.id).collect();
        report(&format!("found {}", ids.join(" ")));
        Ok(())
    });
    report(&format!("check {}", status(begun)));
}

/// Begins a profile lookup, whose end tells the profile.
fn begin_lookup() {
    let data = Freed;
    let begun = soulshale_plugin::OfflinePlayer::begin_lookup("Alex", 0, move |_, found| {
        let _kept = &data;
        report(&format!("profile {}", found?));
        Ok(())
    });
    report(&format!("look up {}", status(begun)));
}

/// Queues tasks the test cancels, each with data the plugin frees.
fn free_later(tasks: usize) -> Result<()> {
    for _ in 0..tasks {
        let data = Freed;
        scheduler::run_on(Owner::Global, 1000, move |_| {
            let _kept = &data;
            Ok(())
        })?;
    }
    Ok(())
}

/// A command that runs for a while, with the plugin's lock, and ends well or not.
fn busy(name: &str, crashes: bool) -> Command<Hostile> {
    Command::literal(name).executes(move |_, _, _| {
        free_later(100)?;
        report("busy");
        std::thread::sleep(std::time::Duration::from_millis(700));
        assert!(!crashes, "it ends badly");
        Ok(1)
    })
}

/// An economy nobody has money in.
struct Broke;

impl soulshale_plugin::services::EconomyProvider for Broke {
    fn name(&self) -> String {
        "broke".to_owned()
    }
    fn currency_name(&self, _: &str, _: bool) -> String {
        "coin".to_owned()
    }
    fn format(&self, _: &str, amount: f64) -> String {
        amount.to_string()
    }
    fn has_account(&self, _: Uuid) -> bool {
        true
    }
    fn create_account(&self, _: Uuid) -> Result<()> {
        Ok(())
    }
    fn balance(&self, _: Uuid, _: &str) -> Result<f64> {
        Ok(0.0)
    }
    fn deposit(&self, _: Uuid, _: &str, _: f64) -> Result<soulshale_plugin::services::Outcome> {
        report("deposit ran");
        Ok(soulshale_plugin::services::Outcome::done(0.0))
    }
    fn withdraw(&self, _: Uuid, _: &str, _: f64) -> Result<soulshale_plugin::services::Outcome> {
        Ok(soulshale_plugin::services::Outcome::done(0.0))
    }
}

/// Calls that come back to the plugin while it runs.
fn answers(load: &mut Load<Hostile>) -> Result<()> {
    use soulshale_plugin::services::{
        Economy, ServicePriority, register_economy, register_placeholders, resolve_placeholders,
    };
    register_placeholders("own", ServicePriority::Normal, |player, params| {
        (params == "who").then(|| player.map_or("nobody".to_owned(), |p| p.to_u128().to_string()))
    })?;
    load.command(Command::literal("outer").executes(|_, ctx, _| {
        let player = Uuid::from_u128(7);
        let text = resolve_placeholders(Some(player), "%own_who%");
        report(&format!("text {text:?}"));
        let world = WorldHandle {
            index: 0,
            generation: 1,
        };
        let ran = ctx
            .world(world)
            .run_command(soulshale_plugin::Sender::Player(player), "inner")?;
        report(&format!("inner {} {}", ran.known, ran.successes));
        let paid = Economy::deposit(player, "", 1.0);
        report(&format!("pay {:?}", paid.map_err(|e| e.code())));
        Ok(1)
    }))?;
    register_economy(ServicePriority::Normal, Broke)?;
    load.command(Command::literal("inner").executes(|_, _, _| {
        report("inner ran");
        Ok(1)
    }))
}

struct Hostile {
    mode: String,
}

impl Plugin for Hostile {
    fn load(load: &mut Load<Self>) -> Result<Self> {
        let mode = std::fs::read_to_string("/data/mode")
            .unwrap_or_default()
            .trim()
            .to_owned();
        report(&format!("load {mode}"));
        match mode.as_str() {
            "files" => {
                report(&format!("etc {}", std::fs::read("/etc/passwd").is_ok()));
                report(&format!(
                    "parent {}",
                    std::fs::read("/data/../permissions.toml").is_ok()
                ));
                report(&format!("root {}", std::fs::read_dir("/").is_ok()));
                report(&format!(
                    "own {}",
                    std::fs::write("/data/own.txt", "x").is_ok()
                ));
            }
            "handles" => {
                report(&format!("forged {}", status(raw::items::count(12345))));
                report(&format!("released {}", status(raw::items::release(777))));
            }
            "denied" => {
                report(&format!(
                    "console {}",
                    status(raw::commands::run_console("say hi"))
                ));
            }
            "links" => {
                report(&format!(
                    "link {}",
                    link("../permissions.toml", "/data/out")
                ));
                report(&format!("through {}", std::fs::read("/data/out").is_ok()));
            }
            "powers" => powers(load)?,
            "packets" => packets()?,
            "optional" => optional(load)?,
            "console" => console(load)?,
            "later" => later(load)?,
            "recent" => recent(load)?,
            "lists" => lists(load)?,
            "answers" => answers(load)?,
            "busy" => load.command(busy("busy", false))?,
            "busy-crash" => load.command(busy("busy", true))?,
            "hoard" => load.command(Command::literal("again").executes(|_, ctx, _| {
                report(&format!("again {:?}", hold_chunks(ctx, 2)));
                Ok(1)
            }))?,
            "disk" => disk(),
            "folders" => folders(load)?,
            "forms" => {
                let sent = raw::bedrock::send_form(Uuid::from_u128(7), "{}");
                report(&format!("sent {}", sent.unwrap_or_default()));
                load.on::<event::BedrockFormResponse>().handle(|_, _, e| {
                    report(&format!("answer {}", e.raw().form));
                    Ok(())
                })?;
            }
            "slow" => {
                load.command(Command::literal("slow").executes(|_, _, _| {
                    report("slow starts");
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    Ok(1)
                }))?;
                load.command(late_command("late"))?;
            }
            "panic-load" => panic!("a panic in load"),
            _ => {}
        }
        if mode == "bench" {
            load.on::<event::PlayerChat>().handle(|_, _, e| {
                std::hint::black_box(e);
                Ok(())
            })?;
            load.on::<event::PlayerToggleSneak>().handle(|_, _, e| {
                std::hint::black_box(e);
                Ok(())
            })?;
        }
        if mode == "waits" {
            load.on::<event::PlayerChat>()
                .beside_ticks()
                .handle(|_, _, e| {
                    report(&format!("chat {}", e.text()));
                    if e.beside() {
                        // Longer than a callback on the main thread may take.
                        std::thread::sleep(std::time::Duration::from_millis(2500));
                        report("chat waited");
                    }
                    Ok(())
                })?;
            load.on::<event::PlayerJoin>().handle(|_, _, _| {
                report("join");
                Ok(())
            })?;
            load.on::<event::PlayerConfigure>().handle(|_, _, _| {
                report("configure");
                Ok(())
            })?;
        }
        if mode == "arrivals" {
            load.on::<event::EntityWorldChange>()
                .handle(|_, _, _| Ok(()))?;
        }
        if mode == "backlog" {
            load.on::<event::PlayerChat>().handle(|_, _, e| {
                report(&format!("chat {}", e.text()));
                Ok(())
            })?;
            load.on::<event::PlayerJoin>().handle(|_, _, e| {
                e.set_message(&soulshale_plugin::Text::plain("too late"));
                report(&format!("join {}", e.name()));
                Ok(())
            })?;
            load.on::<event::PlayerLevelChange>().handle(|_, _, e| {
                if e.new_level() < 0 {
                    match -e.new_level() {
                        200 => begin_places(),
                        n => begin_job(n),
                    }
                    return Ok(());
                }
                report(&format!("level {}", e.new_level()));
                assert!(e.new_level() != 13, "a handler that crashes");
                Ok(())
            })?;
            load.on::<event::PermissionsChanged>().handle(|_, _, e| {
                report(&format!("nodes {}", e.nodes().join(" ")));
                Ok(())
            })?;
            load.on::<event::PlayerLeave>().handle(|_, _, _| {
                report("leave");
                Ok(())
            })?;
            load.on::<event::ResourcesReloadFinish>()
                .handle(|_, _, e| {
                    let ids: Vec<_> = e.problems().into_iter().map(|p| p.id).collect();
                    report(&format!("reload {} {}", e.number(), ids.join(" ")));
                    Ok(())
                })?;
        }
        if mode == "ends" {
            load.on::<event::PlayerChat>().handle(|_, _, e| {
                report(&format!("chat {}", e.text()));
                std::thread::sleep(std::time::Duration::from_millis(300));
                Ok(())
            })?;
        }
        if mode == "busy" {
            load.offer("busy", (1, 0))
                .open("work", |_, _, _| {
                    report("work");
                    std::thread::sleep(std::time::Duration::from_millis(40));
                    Ok(soulshale_plugin::data!({}))
                })
                .register()?;
            load.on::<event::PlayerJoin>().handle(|_, _, _| {
                report("join");
                Ok(())
            })?;
        }
        if mode == "corrupt" {
            // Points the record's name past its memory and cancels, so the record goes back:
            // reading the name traps this guest, and the event stays as it was.
            load.on::<event::PlayerChat>().handle(|_, _, e| {
                let raw = core::ptr::from_ref(e.raw()).cast_mut();
                // SAFETY: none; a hostile guest corrupts its own copy of the record.
                unsafe {
                    (*raw).name.ptr = usize::MAX as *const u8;
                    (*raw).name.len = 1 << 20;
                }
                e.cancel();
                Ok(())
            })?;
        }
        if mode == "fail" {
            load.on::<event::PlayerChat>().handle(|_, _, e| {
                e.cancel();
                Err(Error::new(soulshale_plugin::ErrorCode::Other, "it fails"))
            })?;
        }
        if mode == "event" {
            load.on::<event::PlayerInteract>().handle(|_, _, e| {
                report(&format!("click item refused {}", e.refuses_item()));
                e.refuse_block();
                Ok(())
            })?;
        }
        if mode == "event-trap" {
            load.on::<event::GameplayAction>()
                .handle(|_, _, _| Ok(()))?;
        }
        if ["event", "event-trap", "slow", "last-save"].contains(&mode.as_str()) {
            load.on::<event::PlayerChat>().handle(|this, _ctx, e| {
                if this.mode == "event" {
                    report(&format!("chat {} {}", e.name(), e.text().len()));
                }
                e.cancel();
                if this.mode == "event-trap" {
                    panic!("a panic in the middle of an event");
                }
                Ok(())
            })?;
        }
        Ok(Hostile { mode })
    }

    fn enable(&mut self, ctx: &Ctx<'_>) -> Result<()> {
        report(&format!("enable {}", self.mode));
        match self.mode.as_str() {
            "last-save" | "last-save-crash" => hears("enable")?,
            "last-save-hang" => soulshale_plugin::server::after_last_save(|_| {
                report("hangs");
                loop {
                    std::hint::black_box(0);
                }
            })?,
            "loop" => {
                scheduler::run_on(Owner::Global, 0, |_| {
                    loop {
                        std::hint::black_box(0);
                    }
                })?;
            }
            "sleep" => {
                scheduler::run_on(Owner::Global, 0, |_| {
                    std::thread::sleep(std::time::Duration::from_secs(20));
                    report("slept");
                    Ok(())
                })?;
            }
            "memory" => {
                scheduler::run_on(Owner::Global, 0, |_| {
                    let mut keep: Vec<Vec<u8>> = Vec::new();
                    loop {
                        keep.push(vec![1u8; 1 << 20]);
                    }
                })?;
            }
            "stack" => {
                scheduler::run_on(Owner::Global, 0, |_| {
                    report(&format!("deep {}", deep(0, [0; 64])));
                    Ok(())
                })?;
            }
            "flood" => {
                println!("\u{1b}[31mred\u{1b}[0m\u{7}");
                for i in 0..2000 {
                    println!("flood {i}");
                    soulshale_plugin::info!("flood {i}\nflood second line");
                }
            }
            "tasks" | "slow" => {
                scheduler::run_on(Owner::Global, 1000, |_| {
                    report("a queued task ran");
                    Ok(())
                })?;
            }
            "bench" => {
                scheduler::run_on(Owner::Global, 0, |_| {
                    const N: u32 = 200_000;
                    let start = std::time::Instant::now();
                    for _ in 0..N {
                        std::hint::black_box(raw::scheduler::cancel(std::hint::black_box(0)))?;
                    }
                    let ns = start.elapsed().as_nanos() / u128::from(N);
                    report(&format!("bench host-call {ns}"));
                    Ok(())
                })?;
            }
            "powers" => {
                scheduler::run_on(Owner::Global, 0, |ctx| {
                    let world = WorldHandle {
                        index: 0,
                        generation: 1,
                    };
                    let ran = ctx
                        .world(world)
                        .run_command(soulshale_plugin::Sender::Console, "op Alex");
                    report(&format!("run {}", status(ran)));
                    data(ctx);
                    Ok(())
                })?;
            }
            "newer" => {
                scheduler::run_on(Owner::Global, 0, |ctx| {
                    newer(ctx);
                    Ok(())
                })?;
            }
            "hoard" => {
                scheduler::run_on(Owner::Global, 0, |ctx| {
                    hoard(ctx);
                    Ok(())
                })?;
            }
            "commands" => {
                scheduler::run_on(Owner::Global, 0, |ctx| {
                    for _ in 0..11_000 {
                        ctx.command(late_command("often"))?;
                        ctx.remove_command("often")?;
                    }
                    report("toggled 11000");
                    ctx.command(late_command("late"))
                })?;
            }
            "waits" => {
                scheduler::every(Owner::Background, 0, 1, |_| {
                    report("waits");
                    std::thread::sleep(std::time::Duration::from_millis(2500));
                    report("woke");
                    Ok(())
                })?;
                let data = Freed;
                scheduler::run_on(Owner::Global, 0, move |_| {
                    let _kept = &data;
                    report("once");
                    Ok(())
                })?;
                scheduler::every(Owner::Global, 0, 1, |_| {
                    report("tick");
                    Ok(())
                })?;
            }
            "backlog" | "arrivals" => {
                scheduler::every(Owner::Background, 0, 1, |_| {
                    report("waits");
                    while !std::path::Path::new("/data/go").exists() {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    report("woke");
                    if std::path::Path::new("/data/more").exists() {
                        begin_job(99);
                    }
                    if std::path::Path::new("/data/check").exists() {
                        begin_check();
                    }
                    if std::path::Path::new("/data/look-up").exists() {
                        begin_lookup();
                    }
                    Ok(())
                })?;
                scheduler::every(Owner::Global, 0, 40, |_| {
                    report("seldom");
                    Ok(())
                })?;
            }
            "says" => {
                let alex = Uuid::from_u128(7);
                let own = move |ctx: &Ctx<'_>| {
                    let alex = ctx.entity(alex);
                    Ok::<_, Error>((alex.pushed_on_server()?, alex.pushed_on_client()?))
                };
                let before = own(ctx)?;
                ctx.entity(alex).set_pushed_on_server(false)?;
                ctx.entity(alex).set_pushed_on_client(false)?;
                report(&format!("said {before:?} {:?}", own(ctx)?));
                scheduler::run_on(Owner::Global, 0, move |ctx| {
                    ctx.entity(alex).set_pushed_on_client(true)?;
                    report(&format!("took back {:?}", own(ctx)?));
                    Ok(())
                })?;
            }
            "stored" => stored(ctx)?,
            "count" => {
                scheduler::every(Owner::Global, 0, 1, |_| {
                    report("tick");
                    Ok(())
                })?;
            }
            _ => {}
        }
        Ok(())
    }

    fn disable(&mut self, _ctx: &Ctx<'_>) -> Result<()> {
        report(&format!("disable {}", self.mode));
        if self.mode == "last-save" {
            for _ in 0..14 {
                soulshale_plugin::server::after_last_save(|_| Ok(()))?;
            }
            hears("disable")?;
            report(&format!("more {}", status(hears("more"))));
        }
        assert_ne!(self.mode, "last-save-crash", "a panic in disable");
        while self.mode == "ends" && !std::path::Path::new("/data/go").exists() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Ok(())
    }
}

soulshale_plugin::export_plugin!(Hostile);
