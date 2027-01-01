//! The fake host's side of the access lists: their entries, a new operator, and the events that tell
//! who changed a list.

use soulshale_abi::events::{
    BanChangeEvent, CommandMessageEvent, OperatorChangeEvent, WhitelistChangeEvent,
    WhitelistSwitchEvent, changed_by, event, message_command, message_recipients,
};
use soulshale_abi::server::{AccessEntry, access_list};
use soulshale_abi::{Bool, In, Items, ListSink, PluginId, Status, Str, Uuid, status};

use super::recent::header;
use super::{fire, host};

const ALEX: Uuid = Uuid::from_u128(7);

/// One operator and one banned address.
pub unsafe extern "C" fn access_entries(
    _plugin: PluginId,
    list: u32,
    out: *const ListSink<AccessEntry>,
) -> Status {
    let ip = list == access_list::IP_BAN;
    let entry = AccessEntry {
        size: soulshale_abi::size_of::<AccessEntry>(),
        list,
        player: if ip { Uuid::NIL } else { ALEX },
        name: Str::new(if ip { "192.0.2.7" } else { "Alex" }),
        reason: Str::new(if ip { "spam" } else { "" }),
        expires: 0,
        source: Str::EMPTY,
        created: 0,
        level: if ip { 0 } else { 3 },
        bypasses_player_limit: Bool::from(!ip),
    };
    // SAFETY: the caller's sink, valid for the call.
    unsafe { ((*out).push)((*out).state, &raw const entry) };
    status::OK
}

/// Keeps the level.
pub unsafe extern "C" fn access_set(
    _plugin: PluginId,
    entry: In<AccessEntry>,
    _add: Bool,
) -> Status {
    // SAFETY: the caller's record.
    let set = unsafe { ((*entry).level, (*entry).bypasses_player_limit) };
    host().operators.push(set);
    status::OK
}

/// Alex runs a command of the plugin `shop`, which changes each list.
pub fn change_lists() {
    let (by, by_player, by_plugin) = (changed_by::PLAYER, ALEX, Str::new("shop"));
    let name = Str::new("Kim");
    let player = Uuid::from_u128(8);
    let mut e = BanChangeEvent {
        header: header::<BanChangeEvent>(event::BAN_CHANGE),
        list: access_list::BAN,
        add: 0,
        player,
        name,
        reason: Str::EMPTY,
        source: Str::EMPTY,
        expires: 0,
        by,
        by_player,
        by_plugin,
    };
    fire(&raw mut e.header);
    let mut e = OperatorChangeEvent {
        header: header::<OperatorChangeEvent>(event::OPERATOR_CHANGE),
        level: 2,
        player,
        name,
        previous_level: -1,
        bypasses_player_limit: 0,
        by,
        by_player,
        by_plugin,
    };
    fire(&raw mut e.header);
    let mut e = WhitelistChangeEvent {
        header: header::<WhitelistChangeEvent>(event::WHITELIST_CHANGE),
        player,
        name,
        add: 1,
        by,
        by_player,
        by_plugin,
    };
    fire(&raw mut e.header);
    let mut e = WhitelistSwitchEvent {
        header: header::<WhitelistSwitchEvent>(event::WHITELIST_SWITCH),
        on: 1,
        by,
        by_player,
        by_plugin,
    };
    fire(&raw mut e.header);
}

/// Alex sends a message with `/msg` to two players; whether a plugin stopped it.
pub fn command_message() -> bool {
    // SAFETY: a record of numbers, texts and pointers that may be null.
    let mut e: CommandMessageEvent = unsafe { core::mem::zeroed() };
    e.header = header::<CommandMessageEvent>(event::COMMAND_MESSAGE);
    e.player = ALEX;
    let to = [Uuid::from_u128(8), Uuid::from_u128(9)];
    e.command_kind = message_command::PRIVATE_MESSAGE;
    e.recipients_kind = message_recipients::PLAYERS;
    e.recipients = Items::new(&to);
    fire(&raw mut e.header);
    e.header.cancelled != 0
}
