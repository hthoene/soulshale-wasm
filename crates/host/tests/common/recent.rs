//! The fake host's side of worlds' generators and last save, selections, answers of permission
//! nodes, lag measurements, the worlds of a backup and the events of bans and finished reports.

use soulshale_abi::backups::Backups;
use soulshale_abi::commands::{permission, permission_flag};
use soulshale_abi::events::{BanChangeEvent, ReportEvent, changed_by, event};
use soulshale_abi::server::{Server, access_list, report_kind};
use soulshale_abi::worlds::{GeneratorEntry, WorldCreate};
use soulshale_abi::{
    Bool, Ctx, EventHeader, In, Items, ItemsMut, ListSink, PluginId, Status, Str, Uuid,
    WorldHandle, status,
};

use super::{fake, fire, host, text};

/// The generator of another plugin.
pub unsafe extern "C" fn generators(
    _plugin: PluginId,
    out: *const ListSink<GeneratorEntry>,
) -> Status {
    let entry = GeneratorEntry {
        size: soulshale_abi::size_of::<GeneratorEntry>(),
        plugin: Str::new("openbukkit"),
        name: Str::new("plugin:bukkit"),
    };
    // SAFETY: the caller's sink, valid for the call.
    unsafe { ((*out).push)((*out).state, &raw const entry) };
    status::OK
}

pub unsafe extern "C" fn last_save(_plugin: PluginId, _: WorldHandle, out: *mut i64) -> Status {
    // SAFETY: the caller's place.
    unsafe { *out = 1_700 };
    status::OK
}

/// Keeps the pitch and opens no world.
pub unsafe extern "C" fn create_world(
    _plugin: PluginId,
    spec: In<WorldCreate>,
    _out: *mut WorldHandle,
) -> Status {
    // SAFETY: the caller's record.
    let pitch = unsafe { (*spec).spawn_pitch };
    let mut host = host();
    host.calls.push("worlds.create");
    host.pitches.push(pitch);
    status::NOT_FOUND
}

/// `@a` and `Alex` are the player Alex; nobody has another name.
pub unsafe extern "C" fn select(
    _ctx: Ctx,
    _kind: u32,
    line: Str,
    out: *const ListSink<Uuid>,
) -> Status {
    let line = text(line);
    if line.contains(' ') {
        return status::INVALID_ARGUMENT;
    }
    if ["@a", "Alex"].contains(&line.as_str()) {
        let alex = Uuid::from_u128(7);
        // SAFETY: the caller's sink, valid for the call.
        unsafe { ((*out).push)((*out).state, &raw const alex) };
    }
    status::OK
}

/// A provider that cannot tell about any node.
pub unsafe extern "C" fn permission_states(
    _plugin: PluginId,
    _player: Uuid,
    _nodes: Items<Str>,
    flags: u32,
    out: ItemsMut<u32>,
) -> Status {
    let state = if flags & permission_flag::KNOWN == 0 {
        permission::UNDEFINED
    } else {
        permission::UNKNOWN
    };
    for i in 0..out.len {
        // SAFETY: the caller's places.
        unsafe { *out.ptr.add(i) = state };
    }
    status::OK
}

unsafe extern "C" fn start_lag(_plugin: PluginId, seconds: u32, out: *mut u64) -> Status {
    // SAFETY: the caller's place.
    unsafe { *out = u64::from(seconds) + 100 };
    status::OK
}

pub static SERVER: Server = Server {
    start_lag,
    access_entries: super::lists::access_entries,
    access_set: super::lists::access_set,
    ..fake::f_server::TABLE
};

/// Each plugin has one backup open: the one with its own number.
unsafe extern "C" fn open_backup(plugin: PluginId, _id: Str, out: *mut u64) -> Status {
    // SAFETY: the caller's place.
    unsafe { *out = u64::from(plugin) };
    status::OK
}

/// A backup holds the overworld only.
unsafe extern "C" fn has_world(
    plugin: PluginId,
    backup: u64,
    dimension: Str,
    out: *mut Bool,
) -> Status {
    if backup != u64::from(plugin) {
        return status::NOT_FOUND;
    }
    // SAFETY: the caller's place.
    unsafe { *out = Bool::from(text(dimension) == "minecraft:overworld") };
    status::OK
}

pub static BACKUPS: Backups = Backups {
    open: open_backup,
    has_world,
    ..fake::f_backups::TABLE
};

pub fn header<E>(kind: u32) -> EventHeader {
    EventHeader {
        size: soulshale_abi::size_of::<E>(),
        kind,
        cancelled: 0,
    }
}

/// An address is banned.
pub fn ban_change() {
    let mut e = BanChangeEvent {
        header: header::<BanChangeEvent>(event::BAN_CHANGE),
        list: access_list::IP_BAN,
        add: 1,
        player: Uuid::NIL,
        name: Str::new("192.0.2.7"),
        reason: Str::new("spam"),
        source: Str::new("Server"),
        expires: 5_000,
        by: changed_by::RCON,
        by_player: Uuid::NIL,
        by_plugin: Str::EMPTY,
    };
    fire(&raw mut e.header);
}

/// The lag measurement 105 ended.
pub fn report_finish() {
    let mut e = ReportEvent {
        header: header::<ReportEvent>(event::REPORT_FINISH),
        kind: report_kind::LAG,
        number: 105,
    };
    fire(&raw mut e.header);
}
