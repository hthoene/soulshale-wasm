//! Capabilities: what an operator grants a guest. Each function belongs to one, derived from
//! its interface and owner (`<area>` for `[global]` and `[host]`, `<area>.read`, `<area>.write`),
//! except the dangerous ones of [`DANGEROUS`], which have their own, and the calls [`GUARDED`],
//! [`GUARDED_EVENTS`], [`GUARDED_OUTS`] and [`GUARDED_CANCELS`] describe, which need one more. Dangerous is every
//! function that `safe.txt` does not name, and somebody decides for every new function and
//! every new out field of an event, and for every field added to a released record: [`check`] (each build runs it) fails until it is in one of
//! these lists or in `safe.txt`.
//!
//! Dangerous is what gives a plugin more than the game world: acting as the server's operator
//! or as somebody else, deciding who may join or what players may do, answering for the server
//! to other plugins, what tells who a player is outside the game (addresses, cookies, the data
//! of players who are offline), code, files outside its folder, and jobs that load or replace a
//! whole world.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::model::{Function, Interface, Model, Owner, Ty};

/// Functions with operator power, by capability (never granted automatically).
pub const DANGEROUS: &[(&str, &str, &str)] = &[
    ("soulshale.commands", "run_console", "commands.console"),
    ("soulshale.commands", "run", COMMANDS_RUN),
    ("soulshale.commands", "set_storage", "commands.storage"),
    // Also those that do not run, with their files and why they failed.
    ("soulshale.lifecycle", "all_plugins", "plugins.list"),
    ("soulshale.network", "subscribe", "network.packets"),
    ("soulshale.network", "send", "network.packets"),
    ("soulshale.network", "receive", "network.packets"),
    (
        "soulshale.network",
        "subscribe_transactions",
        "network.packets",
    ),
    ("soulshale.network", "send_transaction", "network.packets"),
    ("soulshale.network", "send_connection", "network.packets"),
    ("soulshale.network", "receive_connection", "network.packets"),
    ("soulshale.network", "hold_configuration", "network.login"),
    (
        "soulshale.network",
        "release_configuration",
        "network.login",
    ),
    ("soulshale.network", "reconfigure", "network.login"),
    ("soulshale.network", "set_login_profile", "network.login"),
    ("soulshale.server", "schedule_restart", "server.restart"),
    ("soulshale.server", "cancel_restart", "server.restart"),
    ("soulshale.server", "start_backup", "server.jobs"),
    ("soulshale.server", "start_pregen", "server.jobs"),
    ("soulshale.server", "cancel_pregen", "server.jobs"),
    // Slows every tick while it runs, and replaces the report before.
    ("soulshale.server", "start_lag", "server.jobs"),
    ("soulshale.server", "access_set", "server.access"),
    (
        "soulshale.server",
        "set_whitelist_enforced",
        "server.access",
    ),
    ("soulshale.server", "access_write", "server.access"),
    ("soulshale.server", "reload_whitelist", "server.access"),
    // The whitelist's switches among others.
    ("soulshale.server", "set_setting", "server.access"),
    ("soulshale.server", "access_list", "server.lists"),
    ("soulshale.server", "ban_entries", "server.lists"),
    // The same lists with names and details. Banned addresses are in `ban_entries` too.
    ("soulshale.server", "access_entries", "server.lists"),
    ("soulshale.server", "set_max_players", "server.settings"),
    ("soulshale.server", "set_maintenance", "server.settings"),
    (
        "soulshale.server",
        "set_spawn_protection",
        "server.settings",
    ),
    ("soulshale.services", "economy_register", PROVIDE),
    ("soulshale.services", "economy_payments_register", PROVIDE),
    // Tells every plugin that payments are safe.
    ("soulshale.services", "economy_payments_saved", PROVIDE),
    ("soulshale.services", "groups_register", PROVIDE),
    ("soulshale.services", "protection_register", PROVIDE),
    ("soulshale.services", "protection_area_register", PROVIDE),
    ("soulshale.client", "request_cookie", COOKIES),
    ("soulshale.client", "store_cookie", COOKIES),
    ("soulshale.players", "saved_data", "players.offline"),
    ("soulshale.players", "data_on_disk", "players.offline"),
    ("soulshale.players", "save_data", "players.offline"),
    ("soulshale.players", "saved_record", "players.offline"),
    // Whole inventories.
    ("soulshale.players", "replace_record", "players.offline"),
    ("soulshale.data", "modify_registry", "data.registries"),
    // Reads every data pack, for as long as a start and with a second set of the game's data.
    ("soulshale.data", "begin_check_packs", PACKS),
    // What `/reload` and `/datapack` do: the recipes, loot and functions of the whole server.
    ("soulshale.data", "reload_packs", PACKS),
    // Up to 10 seconds and 350 MiB of the server's memory in one call, which cannot be stopped.
    ("soulshale.data", "upgrade_chunk", "data.upgrade"),
    // For the whole server until it stops, also after the plugin is gone.
    ("soulshale.data", "set_attribute_max", "server.settings"),
    ("soulshale.players", "kick", "players.kick"),
    ("soulshale.players", "transfer", "players.transfer"),
    ("soulshale.players", "set_profile", "players.profile"),
    ("soulshale.worlds", "create", "worlds.manage"),
    ("soulshale.worlds", "open", "worlds.manage"),
    ("soulshale.worlds", "unload", "worlds.manage"),
    ("soulshale.worlds", "unload_now", "worlds.manage"),
    // The world's folder, with everything players built.
    ("soulshale.worlds", "delete_world", "worlds.delete"),
    ("soulshale.worlds", "snapshot", "worlds.manage"),
    ("soulshale.worlds", "snapshot_limited", "worlds.manage"),
    ("soulshale.worlds", "move_world", "worlds.manage"),
    // Up to a second in one call that cannot be stopped, and thousands of chunks in the memory.
    ("soulshale.worldgen", "area_open", AREAS),
    ("soulshale.worldgen", "area_generate", AREAS),
    ("soulshale.worldgen", "area_read", AREAS),
    ("soulshale.worldgen", "area_updates", AREAS),
    ("soulshale.worldgen", "area_entities", AREAS),
    ("soulshale.worldgen", "area_release", AREAS),
    ("soulshale.worldgen", "area_copy", AREAS),
    ("soulshale.worldgen", "area_feature", AREAS),
    ("soulshale.worldgen", "structure_start", AREAS),
    ("soulshale.worldgen", "area_structure", AREAS),
    ("soulshale.worldgen", "structure_release", AREAS),
    // What players built and stored in every world, also what is gone from it. Reading a region
    // unpacks it on the server's disk.
    ("soulshale.backups", "list", BACKUPS),
    ("soulshale.backups", "open", BACKUPS),
    ("soulshale.backups", "close", BACKUPS),
    ("soulshale.backups", "chunk_nbt", BACKUPS),
    ("soulshale.backups", "entities_nbt", BACKUPS),
    ("soulshale.backups", "has_world", BACKUPS),
    ("soulshale.trim", "run_create", "trim.manage"),
    ("soulshale.trim", "run_write", "trim.manage"),
    ("soulshale.trim", "run_remove", "trim.manage"),
    ("soulshale.trim", "remove", "trim.manage"),
    ("soulshale.trim", "restore", "trim.manage"),
    // Chunks whatever they hold, with players' buildings.
    ("soulshale.trim", "remove_chosen", "trim.delete"),
    ("soulshale.trim", "begin_remove_chosen", "trim.delete"),
    ("soulshale.trim", "begin_restore", "trim.manage"),
    ("soulshale.trim", "backup", "trim.manage"),
    ("soulshale.slots", "player_data", "players.storage"),
    ("soulshale.network", "subscribe_http", "network.http"),
    ("soulshale.fakeplayers", "place", "players.fake"),
    ("soulshale.fakeplayers", "remove", "players.fake"),
    ("soulshale.fakeplayers", "take_packet", "players.fake"),
];

const COMMANDS_RUN: &str = "commands.run";
const COMMANDS_WATCH: &str = "commands.watch";
const BLOCKS: &str = "soulshale.blocks";
const CHUNKS: &str = "soulshale.chunks";
const ENTITIES: &str = "soulshale.entities";
const ITEMS: &str = "soulshale.items";
const STRUCTURES: &str = "soulshale.structures";
const PROVIDE: &str = "services.provide";
const COOKIES: &str = "players.cookies";
const AREAS: &str = "worldgen.areas";
const BACKUPS: &str = "backups.read";
const PACKS: &str = "data.packs";
const WORLDS: &str = "soulshale.worlds";

/// A function that needs one more capability for some arguments.
#[derive(Clone, Copy)]
pub struct Guarded {
    /// Its interface.
    pub interface: &'static str,
    /// Its name.
    pub function: &'static str,
    /// The parameters that decide, or their fields.
    pub params: &'static [&'static str],
    /// The function of the layer's `guard` module that says whether the value needs it.
    pub guard: &'static str,
    /// What such a value is, for the message.
    pub what: &'static str,
    /// The capability.
    pub capability: &'static str,
}

/// A function that writes data of blocks, entities or items: a command in it that the server
/// would run later needs the capability to run commands.
const fn data(
    interface: &'static str,
    function: &'static str,
    params: &'static [&'static str],
    guard: &'static str,
) -> Guarded {
    Guarded {
        interface,
        function,
        params,
        guard,
        what: "a command",
        capability: COMMANDS_RUN,
    }
}

/// A function that sends a packet to the server as a client: one with a command needs the
/// capability to run commands, besides the function's own.
const fn packet(function: &'static str) -> Guarded {
    Guarded {
        interface: "soulshale.network",
        function,
        params: &["body"],
        guard: "command_packet",
        what: "a packet with a command",
        capability: COMMANDS_RUN,
    }
}

/// A function that opens a world: giving an existing one another generator changes for good what
/// is generated there, for all plugins, so it needs more than creating and loading worlds.
const fn opens(function: &'static str) -> Guarded {
    Guarded {
        interface: WORLDS,
        function,
        params: &["spec.flags"],
        guard: "replaces_generator",
        what: "REPLACE_GENERATOR",
        capability: "worlds.generator",
    }
}

/// Functions that need a dangerous capability for some arguments, checked at each call.
pub const GUARDED: &[Guarded] = &[
    opens("create"),
    opens("open"),
    Guarded {
        interface: "soulshale.commands",
        function: "register_permission",
        params: &["node"],
        guard: "foreign_node",
        what: "a node that is not the plugin's own",
        capability: "commands.permissions",
    },
    Guarded {
        interface: "soulshale.commands",
        function: "grant",
        params: &["node"],
        guard: "foreign_node",
        what: "a node that is not the plugin's own",
        capability: "commands.permissions",
    },
    Guarded {
        interface: "soulshale.commands",
        function: "grant_many",
        params: &["nodes"],
        guard: "foreign_nodes",
        what: "a node that is not the plugin's own",
        capability: "commands.permissions",
    },
    Guarded {
        interface: "soulshale.network",
        function: "send_plugin_message",
        params: &["channel"],
        guard: "proxy_channel",
        what: "a channel of the proxy",
        capability: "network.proxy",
    },
    packet("receive"),
    packet("receive_connection"),
    data(BLOCKS, "merge_entity_nbt", &["snbt"], "snbt_command"),
    data(BLOCKS, "merge_entity_nbt_bytes", &["nbt"], "nbt_command"),
    data(BLOCKS, "update_state", &["spec.nbt"], "nbt_command"),
    data(BLOCKS, "act", &["spec.data"], "snbt_command"),
    data(CHUNKS, "write", &["data.block_entities_in"], "nbt_command"),
    data(
        CHUNKS,
        "write_queued",
        &["data.block_entities_in"],
        "nbt_command",
    ),
    data(
        CHUNKS,
        "write_as",
        &["data.block_entities_in"],
        "nbt_command",
    ),
    data(
        CHUNKS,
        "write_as_queued",
        &["data.block_entities_in"],
        "nbt_command",
    ),
    data(ENTITIES, "merge_nbt", &["snbt"], "snbt_command"),
    data(ENTITIES, "merge_nbt_bytes", &["nbt"], "nbt_command"),
    data(ENTITIES, "load_nbt_bytes", &["nbt"], "nbt_command"),
    data(ENTITIES, "spawn", &["spec.nbt"], "snbt_command"),
    data(ENTITIES, "spawn_list", &["entities"], "nbt_command"),
    data(ENTITIES, "spawn_prepared", &["spec.nbt"], "snbt_command"),
    data(ENTITIES, "drop_slot", &["spec.nbt"], "snbt_command"),
    data(ENTITIES, "act", &["spec.data"], "snbt_command"),
    data(ENTITIES, "act_text", &["spec.data"], "snbt_command"),
    data(ITEMS, "from_snbt", &["snbt"], "snbt_command"),
    data(ITEMS, "from_nbt", &["nbt"], "nbt_command"),
    data(ITEMS, "from_wire", &["wire"], "wire_command"),
    data(
        ITEMS,
        "set_component",
        &["name", "snbt"],
        "component_command",
    ),
    data(ITEMS, "set_components", &["nbt"], "nbt_command"),
    data(
        "soulshale.inventories",
        "open_menu",
        &["spec.offers"],
        "snbt_command",
    ),
    data(STRUCTURES, "place", &["template"], "template_command"),
    data(STRUCTURES, "place_begin", &["template"], "template_command"),
    data(STRUCTURES, "store", &["template"], "template_command"),
    data(
        "soulshale.advancements",
        "load",
        &["json"],
        "reward_function",
    ),
];

/// Events a plugin gets only with a dangerous capability: `(kind, capability)`. Without it the
/// plugin may add handlers, which are not called.
pub const GUARDED_EVENTS: &[(&str, &str)] = &[
    ("PLAYER_COMMAND", COMMANDS_WATCH),
    ("SERVER_COMMAND", COMMANDS_WATCH),
    ("BLOCK_COMMAND", COMMANDS_WATCH),
    ("UNKNOWN_COMMAND", COMMANDS_WATCH),
    // Also private messages (`/msg`).
    ("COMMAND_MESSAGE", COMMANDS_WATCH),
    ("TAB_COMPLETE", COMMANDS_WATCH),
    ("COOKIE_RESPONSE", COOKIES),
    // What plugins and the server write may hold anything: names, places, errors with paths.
    // Without the capabilities for commands and addresses the layer leaves such lines out.
    ("SERVER_LOG", "server.log"),
    // What `ban_entries` tells: who is banned and why, and addresses.
    ("BAN_CHANGE", "server.lists"),
    // Who is an operator, also of players who are offline.
    ("OPERATOR_CHANGE", "server.lists"),
];

/// The events with a command line, and its field: no plugin gets those of the layer's own
/// command, so none can refuse or change them.
pub const COMMAND_LINES: &[(&str, &str)] = &[
    ("PLAYER_COMMAND", "text"),
    ("SERVER_COMMAND", "command"),
    ("BLOCK_COMMAND", "command"),
];

/// Events whose cancellation needs a dangerous capability: `(kind, only taking it back,
/// capability)`. A refused login is a cancelled event, so letting the player in takes one back.
pub const GUARDED_CANCELS: &[(&str, bool, &str)] = &[
    ("PLAYER_PRE_LOGIN", true, "network.login"),
    ("PLAYER_LOGIN", true, "network.login"),
    ("SERVER_RESTART_SCHEDULE", false, "server.restart"),
    ("SERVER_BACKUP_START", false, "server.jobs"),
    ("WORLD_PREGEN_START", false, "server.jobs"),
    ("WHITELIST_CHANGE", false, "server.access"),
];

/// The capability to read players' IP addresses; without it the fields are empty.
pub const ADDRESSES: &str = "players.addresses";
/// The records whose `address` needs it.
const WITH_ADDRESS: &[&str] = &[
    "ClientInfo",
    "ConnectionCloseEvent",
    "LoginEvent",
    "PlayerConfigureEvent",
    "ServerCommandEvent",
    "ServerListPingEvent",
];
/// Records with an address that only functions of a dangerous capability pass.
const OPEN_ADDRESS: &[&str] = &["HttpEvent", "PacketEvent"];

/// The method of the layer's `Cx` that empties a text guests read only with one more capability:
/// IP addresses ([`ADDRESSES`]), and the ids of other plugins outside `lifecycle.plugins`, which
/// need the capability of that list.
pub fn emptied_by(record: &str, field: &str) -> Option<&'static str> {
    match (record, field) {
        (_, "address") if WITH_ADDRESS.contains(&record) => Some("address"),
        ("ChunkHold" | "GeneratorEntry" | "EntitySpawnEvent", "plugin") | (_, "by_plugin") => {
            Some("plugin_name")
        }
        _ => None,
    }
}

/// An entry of [`GUARDED_OUTS`].
pub type GuardedOut = (
    &'static str,
    &'static str,
    &'static [&'static str],
    Option<&'static str>,
    &'static str,
);

/// Out fields of event records that need a dangerous capability in some event kinds:
/// `(record, field, kinds, the function of the layer's guard module that says whether the text
/// needs it (always without one), capability)`.
pub const GUARDED_OUTS: &[GuardedOut] = &[
    (
        "PlayerTextEvent",
        "text_out",
        &["PLAYER_COMMAND"],
        None,
        COMMANDS_RUN,
    ),
    (
        "ServerCommandEvent",
        "command_out",
        &["SERVER_COMMAND"],
        None,
        COMMANDS_RUN,
    ),
    (
        "BlockCommandEvent",
        "command_out",
        &["BLOCK_COMMAND"],
        None,
        COMMANDS_RUN,
    ),
    (
        "LoginEvent",
        "profile_out",
        &["PLAYER_PRE_LOGIN", "PLAYER_LOGIN"],
        None,
        "network.login",
    ),
    (
        "SignChangeEvent",
        "lines_out",
        &["SIGN_CHANGE"],
        Some("sign_command"),
        COMMANDS_RUN,
    ),
    (
        "TradeEvent",
        "trade_out",
        &["VILLAGER_ACQUIRE_TRADE", "VILLAGER_REPLENISH_TRADE"],
        Some("trade_command"),
        COMMANDS_RUN,
    ),
];

/// Capabilities older plugins request that no function has any more: they give nothing.
pub const RETIRED: &[&str] = &["commands.write"];

/// The functions (`interface: names`) and the out fields of events (`events: Record.field`)
/// somebody looked at and found safe.
const SAFE: &str = include_str!("safe.txt");

/// The capability of the guest's own files (`/data`), granted by default.
pub const STORAGE: &str = "storage";

/// The capability of a function.
pub fn capability(i: &Interface, f: &Function) -> String {
    if let Some((_, _, cap)) = DANGEROUS
        .iter()
        .find(|(iface, name, _)| *iface == i.name && *name == f.name)
    {
        return (*cap).to_owned();
    }
    match f.owner {
        Owner::Global | Owner::Host => i.area.to_owned(),
        Owner::Read => format!("{}.read", i.area),
        Owner::Write => format!("{}.write", i.area),
    }
}

/// The lines of `safe.txt` as `interface.function`, `events: Record.field` and
/// `later: Record.field`.
fn safe() -> BTreeSet<String> {
    SAFE.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once(':'))
        .flat_map(|(group, names)| {
            names.split_whitespace().map(move |name| match group {
                "events" | "later" => format!("{group}: {name}"),
                _ => format!("{group}.{name}"),
            })
        })
        .collect()
}

/// The out fields of the events guests get, as in `safe.txt`.
fn outs(model: &Model) -> BTreeSet<String> {
    let records = model.event_records.iter();
    records
        .filter_map(|r| model.records.get(r))
        .flat_map(|r| {
            let outs = r.fields.iter().chain(r.later());
            let outs = outs.filter(|f| matches!(f.ty, Ty::Out(_)));
            outs.map(|f| format!("events: {}.{}", r.name, f.name))
        })
        .collect()
}

/// Checks that every function guests get and every out field of an event is classified, and
/// that the lists name nothing else.
///
/// # Errors
/// What is not classified, classified twice, or not there.
pub fn check(model: &Model) -> Result<(), String> {
    let mut all = outs(model);
    let later = crate::later::names(model).into_iter();
    all.extend(
        later
            .filter(|(_, out)| !out)
            .map(|(f, _)| format!("later: {f}")),
    );
    for i in &model.interfaces {
        let functions = i.functions.iter().filter(|f| f.excluded.is_none());
        all.extend(functions.map(|f| format!("{}.{}", i.name, f.name)));
    }
    let safe = safe();
    let mut decided: BTreeSet<String> = DANGEROUS
        .iter()
        .map(|(i, f, _)| format!("{i}.{f}"))
        .chain(
            GUARDED
                .iter()
                .map(|g| format!("{}.{}", g.interface, g.function)),
        )
        .chain(
            GUARDED_OUTS
                .iter()
                .map(|(r, f, ..)| format!("events: {r}.{f}")),
        )
        .collect();
    if let Some(twice) = safe.intersection(&decided).next() {
        return Err(format!("safe.txt and a list of caps.rs both name {twice}"));
    }
    decided.extend(safe);
    let join = |names: Vec<&String>| {
        let names: Vec<&str> = names.into_iter().map(String::as_str).collect();
        names.join(", ")
    };
    let open: Vec<&String> = all.difference(&decided).collect();
    if !open.is_empty() {
        return Err(format!(
            "decide whether plugins may use {} without the owner's approval: add it to \
             crates/gen/src/safe.txt, or to DANGEROUS, GUARDED or GUARDED_OUTS in caps.rs",
            join(open)
        ));
    }
    let undecided = model.records.values().find(|r| {
        r.fields
            .iter()
            .chain(&r.late)
            .any(|f| f.name == "address" && f.ty == Ty::Str)
            && !WITH_ADDRESS.contains(&r.name.as_str())
            && !OPEN_ADDRESS.contains(&r.name.as_str())
    });
    if let Some(r) = undecided {
        return Err(format!(
            "decide whether plugins may read {}.address without the owner's approval: add the \
             record to WITH_ADDRESS or OPEN_ADDRESS in caps.rs",
            r.name
        ));
    }
    let gone: Vec<&String> = decided.difference(&all).collect();
    if !gone.is_empty() {
        return Err(format!(
            "safe.txt or caps.rs name {}, which guests do not get",
            join(gone)
        ));
    }
    Ok(())
}

/// Whether a function is safe to grant without asking: `safe.txt` names it, or it is safe but
/// for some arguments. One that is dangerous whatever it gets stays so.
fn is_safe(safe: &BTreeSet<String>, i: &Interface, f: &Function) -> bool {
    let guarded = |g: &Guarded| g.interface == i.name && g.function == f.name;
    let dangerous =
        |(name, function, _): &(&str, &str, &str)| *name == i.name && *function == f.name;
    safe.contains(&format!("{}.{}", i.name, f.name))
        || (GUARDED.iter().any(guarded) && !DANGEROUS.iter().any(dangerous))
}

/// The table of every function's capability as Rust source: `CAPABILITIES` with
/// `(interface, function, capability, dangerous)`, `NEWER` with the minor a safe capability came
/// with, and `INTERFACES` with each interface's WIT package name and minor.
pub fn table(model: &Model) -> String {
    let safe = safe();
    let mut out = String::new();
    let _ = writeln!(
        out,
        "// Generated by soulshale-wasm-gen from the Soulshale plugin ABI; do not edit.\n\n/// `(interface, function, capability, dangerous)` of every function guests get.\npub const CAPABILITIES: &[(&str, &str, &str, bool)] = &["
    );
    for i in &model.interfaces {
        for f in i.functions.iter().filter(|f| f.excluded.is_none()) {
            let dangerous = !is_safe(&safe, i, f);
            let _ = writeln!(
                out,
                "    (\"{}\", \"{}\", \"{}\", {dangerous}),",
                i.name,
                f.name,
                capability(i, f)
            );
        }
    }
    // After the functions' own rows: the first row of a function is the one it always needs.
    for g in GUARDED {
        let _ = writeln!(
            out,
            "    (\"{}\", \"{}\", \"{}\", true),",
            g.interface, g.function, g.capability
        );
    }
    for (_, _, kinds, _, capability) in GUARDED_OUTS {
        for kind in *kinds {
            let _ = writeln!(
                out,
                "    (\"soulshale.events\", \"change {kind}\", \"{capability}\", true),"
            );
        }
    }
    for (kind, capability) in GUARDED_EVENTS {
        let _ = writeln!(
            out,
            "    (\"soulshale.events\", \"getting {kind}\", \"{capability}\", true),"
        );
    }
    for (kind, _, capability) in GUARDED_CANCELS {
        let _ = writeln!(
            out,
            "    (\"soulshale.events\", \"decide {kind}\", \"{capability}\", true),"
        );
    }
    let _ = writeln!(
        out,
        "    (\"soulshale.players\", \"addresses\", \"{ADDRESSES}\", true),"
    );
    let _ = writeln!(
        out,
        "];\n\n/// Capabilities older plugins request that give nothing any more.\npub const RETIRED: &[&str] = &{RETIRED:?};"
    );
    let _ = writeln!(
        out,
        "\n/// `(interface, capability, minor)` of the safe capabilities whose first function came with a\n/// later minor of the interface.\npub const NEWER: &[(&str, &str, u16)] = &["
    );
    for i in &model.interfaces {
        let mut first: BTreeMap<String, u16> = BTreeMap::new();
        for (f, minor) in i.since() {
            if f.excluded.is_none() && is_safe(&safe, i, f) {
                let since = first.entry(capability(i, f)).or_insert(minor);
                *since = minor.min(*since);
            }
        }
        for (capability, minor) in first.iter().filter(|(_, minor)| **minor > 0) {
            let _ = writeln!(out, "    (\"{}\", \"{capability}\", {minor}),", i.name);
        }
    }
    let _ = writeln!(
        out,
        "];\n\n/// `(interface, WIT package, minor)` of every interface guests reach.\npub const INTERFACES: &[(&str, &str, u16)] = &["
    );
    for i in model.interfaces.iter().filter(|i| !i.excluded()) {
        let _ = writeln!(
            out,
            "    (\"{}\", \"{}\", {}),",
            i.name,
            crate::wit::package(i.area),
            i.minor
        );
    }
    let _ = writeln!(out, "];");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_function_and_event_is_classified() {
        let mut model = Model::build().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(check(&model), Ok(()));

        let new = |m: &mut Model, name: &str| {
            let commands = m
                .interfaces
                .iter_mut()
                .find(|i| i.name == "soulshale.commands");
            if let Some(f) = commands.and_then(|i| i.functions.first_mut()) {
                name.clone_into(&mut f.name);
            }
        };
        new(&mut model, "a_new_function");
        let error = check(&model).err().unwrap_or_default();
        assert!(
            error.contains("soulshale.commands.a_new_function"),
            "{error}"
        );
    }
}
