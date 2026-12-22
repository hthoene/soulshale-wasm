//! Capabilities: what an operator grants a guest. Each function belongs to one, derived from
//! its interface and owner (`<area>` for `[global]` and `[host]`, `<area>.read`, `<area>.write`),
//! except the dangerous ones of [`DANGEROUS`], which have their own, and the calls [`GUARDED`],
//! [`GUARDED_OUTS`] and [`GUARDED_CANCELS`] describe, which need one more. Dangerous is every
//! function that `safe.txt` does not name, and somebody decides for every new function and
//! every new out field of an event: [`check`] (each build runs it) fails until it is in one of
//! these lists or in `safe.txt`.
//!
//! Dangerous is what gives a plugin more than the game world: acting as the server's operator
//! or as somebody else, deciding who may join or what players may do, answering for the server
//! to other plugins, what tells who a player is outside the game (addresses, cookies, the data
//! of players who are offline), code, files outside its folder, and jobs that load or replace a
//! whole world.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::model::{Function, Interface, Model, Owner, Ty};

/// Functions with operator power, by capability (never granted automatically).
pub const DANGEROUS: &[(&str, &str, &str)] = &[
    ("soulshale.commands", "run_console", "commands.console"),
    ("soulshale.commands", "run", COMMANDS_RUN),
    ("soulshale.commands", "set_storage", "commands.storage"),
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
    ("soulshale.server", "access_set", "server.access"),
    (
        "soulshale.server",
        "set_whitelist_enforced",
        "server.access",
    ),
    ("soulshale.server", "access_list", "server.lists"),
    ("soulshale.server", "ban_entries", "server.lists"),
    ("soulshale.server", "set_max_players", "server.settings"),
    ("soulshale.server", "set_maintenance", "server.settings"),
    (
        "soulshale.server",
        "set_spawn_protection",
        "server.settings",
    ),
    ("soulshale.services", "economy_register", PROVIDE),
    ("soulshale.services", "groups_register", PROVIDE),
    ("soulshale.services", "protection_register", PROVIDE),
    ("soulshale.client", "request_cookie", COOKIES),
    ("soulshale.client", "store_cookie", COOKIES),
    ("soulshale.players", "saved_data", "players.offline"),
    ("soulshale.players", "save_data", "players.offline"),
    ("soulshale.data", "modify_registry", "data.registries"),
    ("soulshale.players", "kick", "players.kick"),
    ("soulshale.players", "transfer", "players.transfer"),
    ("soulshale.players", "set_profile", "players.profile"),
    ("soulshale.worlds", "create", "worlds.manage"),
    ("soulshale.worlds", "open", "worlds.manage"),
    ("soulshale.worlds", "unload", "worlds.manage"),
    ("soulshale.worlds", "unload_now", "worlds.manage"),
    ("soulshale.trim", "run_create", "trim.manage"),
    ("soulshale.trim", "run_write", "trim.manage"),
    ("soulshale.trim", "run_remove", "trim.manage"),
    ("soulshale.trim", "remove", "trim.manage"),
    ("soulshale.trim", "restore", "trim.manage"),
    ("soulshale.trim", "backup", "trim.manage"),
    ("soulshale.slots", "player_data", "players.storage"),
    ("soulshale.network", "subscribe_http", "network.http"),
    ("soulshale.fakeplayers", "place", "players.fake"),
    ("soulshale.fakeplayers", "remove", "players.fake"),
    ("soulshale.fakeplayers", "take_packet", "players.fake"),
];

const COMMANDS_RUN: &str = "commands.run";
const PROVIDE: &str = "services.provide";
const COOKIES: &str = "players.cookies";

/// A function that needs one more capability for some arguments.
pub struct Guarded {
    /// Its interface.
    pub interface: &'static str,
    /// Its name.
    pub function: &'static str,
    /// The parameter that decides.
    pub param: &'static str,
    /// The function of the layer's `guard` module that says whether the value needs it.
    pub guard: &'static str,
    /// The capability.
    pub capability: &'static str,
}

/// Functions that need a dangerous capability for some arguments, checked at each call.
pub const GUARDED: &[Guarded] = &[
    Guarded {
        interface: "soulshale.commands",
        function: "register_permission",
        param: "node",
        guard: "foreign_node",
        capability: "commands.permissions",
    },
    Guarded {
        interface: "soulshale.commands",
        function: "grant",
        param: "node",
        guard: "foreign_node",
        capability: "commands.permissions",
    },
    Guarded {
        interface: "soulshale.network",
        function: "send_plugin_message",
        param: "channel",
        guard: "proxy_channel",
        capability: "network.proxy",
    },
    Guarded {
        interface: "soulshale.events",
        function: "subscribe",
        param: "spec",
        guard: "cookie_event",
        capability: COOKIES,
    },
];

/// Events whose cancellation needs a dangerous capability: `(kind, only taking it back,
/// capability)`. A refused login is a cancelled event, so letting the player in takes one back.
pub const GUARDED_CANCELS: &[(&str, bool, &str)] = &[
    ("PLAYER_PRE_LOGIN", true, "network.login"),
    ("PLAYER_LOGIN", true, "network.login"),
    ("SERVER_COMMAND", false, COMMANDS_RUN),
    ("SERVER_RESTART_SCHEDULE", false, "server.restart"),
    ("SERVER_BACKUP_START", false, "server.jobs"),
    ("WORLD_PREGEN_START", false, "server.jobs"),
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

/// Whether a field is an IP address that [`ADDRESSES`] opens.
pub fn is_address(record: &str, field: &str) -> bool {
    field == "address" && WITH_ADDRESS.contains(&record)
}

/// Out fields of event records that need a dangerous capability in some event kinds:
/// `(record, field, kinds, capability)`.
pub const GUARDED_OUTS: &[(&str, &str, &[&str], &str)] = &[
    (
        "PlayerTextEvent",
        "text_out",
        &["PLAYER_COMMAND"],
        COMMANDS_RUN,
    ),
    (
        "ServerCommandEvent",
        "command_out",
        &["SERVER_COMMAND"],
        COMMANDS_RUN,
    ),
    (
        "BlockCommandEvent",
        "command_out",
        &["BLOCK_COMMAND"],
        COMMANDS_RUN,
    ),
    (
        "LoginEvent",
        "profile_out",
        &["PLAYER_PRE_LOGIN", "PLAYER_LOGIN"],
        "network.login",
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

/// The lines of `safe.txt` as `interface.function` and `events: Record.field`.
fn safe() -> BTreeSet<String> {
    SAFE.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once(':'))
        .flat_map(|(group, names)| {
            names.split_whitespace().map(move |name| match group {
                "events" => format!("events: {name}"),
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
            let outs = r.fields.iter().filter(|f| matches!(f.ty, Ty::Out(_)));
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
                .map(|(r, f, _, _)| format!("events: {r}.{f}")),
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
/// for some arguments.
fn is_safe(safe: &BTreeSet<String>, i: &Interface, f: &Function) -> bool {
    let guarded = |g: &Guarded| g.interface == i.name && g.function == f.name;
    safe.contains(&format!("{}.{}", i.name, f.name)) || GUARDED.iter().any(guarded)
}

/// The table of every function's capability as Rust source: `CAPABILITIES` with
/// `(interface, function, capability, dangerous)`, and `INTERFACES` with each interface's WIT
/// package name and minor.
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
    for (_, _, kinds, capability) in GUARDED_OUTS {
        for kind in *kinds {
            let _ = writeln!(
                out,
                "    (\"soulshale.events\", \"change {kind}\", \"{capability}\", true),"
            );
        }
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
        "\n/// `(interface, WIT package, minor)` of every interface guests reach.\npub const INTERFACES: &[(&str, &str, u16)] = &["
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
