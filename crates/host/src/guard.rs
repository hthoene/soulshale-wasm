//! The calls and changes that need a capability beyond that of their function, depending on
//! what a guest passes (the generator's `GUARDED` and `GUARDED_OUTS`), and the answer to a
//! guest that lacks one: `DENIED`, with one line in the console that says how to give it.

use core::ffi::c_void;
use core::sync::atomic::{AtomicU8, Ordering};
use std::sync::PoisonError;

use soulshale_abi::data::pack_flag;
use soulshale_abi::events::event::{
    self, BEDROCK_FORM_RESPONSE, GAMEPLAY_ACTION, PLAYER_CONNECTION_CLOSE,
};
use soulshale_abi::events::{
    ActionEvent, ConnectionCloseEvent, FormResponseEvent, LogLine, PlayerTextEvent, ServerLogEvent,
    log_flag, subscribe_flag,
};
use soulshale_abi::network::{PacketEvent, packet_direction, packet_state};
use soulshale_abi::{Bytes, EventHeader, Items, PluginId, Str, status};
use soulshale_wasm_manifest::called;

use crate::glue::{
    self, ACTION_NAMES, CANCELLABLE, COMMAND_LINES, CommandSpec, EVENT_NAMES, Error,
    GUARDED_CANCELS, GUARDED_EVENTS, GUARDED_OUTS, OWN_KIND_ACTIONS, PackChange, SubscribeSpec,
};
use crate::patience::Late;
use crate::rt::{Cx, Fail};
use crate::scan;
use crate::state::State;

/// Reads an out field of the event record a header starts.
pub type OutField = fn(*const EventHeader) -> *const c_void;

/// Reads the command line of the event record a header starts.
pub type Line = fn(*const EventHeader) -> Str;

/// The layer's own command.
const COMMAND: &str = "wasm";

/// Whether the guest has `capability`, for its own question: it asks before it uses something, so
/// the console says nothing.
pub fn granted(state: &State, capability: &str) -> bool {
    let (Some(guest), Some(layer)) = (state.guest.upgrade(), crate::layer()) else {
        return false;
    };
    // The server decides about calls by what the operator lists now, without a reload.
    if called(capability).is_some() {
        let perms = layer.perms.lock().unwrap_or_else(PoisonError::into_inner);
        return perms.granted(&guest.id, capability);
    }
    guest.granted.iter().any(|c| c == capability)
}

/// Checks that the guest has `capability`, which `what` needs.
pub fn require(state: &State, capability: &'static str, what: &str) -> Result<(), Fail> {
    let guest = state.guest.upgrade();
    if guest
        .as_ref()
        .is_some_and(|g| g.granted.iter().any(|c| c == capability))
    {
        return Ok(());
    }
    if let (Some(guest), Some(layer)) = (guest, crate::layer())
        && guest.lacks(capability)
    {
        crate::native::warn(&format!(
            "{id}: {what} needs the capability `{capability}`, which it does not have. If you \
             trust the plugin with it, run `/wasm grant {id} {capability}` or add it to {id} \
             under [grants] in {file}",
            id = guest.id,
            file = layer.dir.join("permissions.toml").display(),
        ));
    }
    Err(Fail::new(
        status::DENIED,
        format!("{what} needs the capability `{capability}`, which this plugin does not have"),
    ))
}

/// `DENIED` for a function whose capability the guest does not have.
pub fn denied(state: &State, interface: &str, function: &str) -> Error {
    let capability = soulshale_wasm_manifest::capability(interface, function).unwrap_or("?");
    let what = format!("{interface}.{function}");
    match require(state, capability, &what) {
        Err(f) => f.into(),
        // The operator listed it after the guest was linked: the reload gives it.
        Ok(()) => Fail::new(status::DENIED, what).into(),
    }
}

/// A name without what authors write in different ways (`My-Plugin`, `my_plugin`).
fn namespace(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric() || *c == '*')
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether a permission node is not the guest's own (`<its id>.…`). The server refuses its
/// own nodes and other plugins' for every guest, whatever its capabilities.
pub fn foreign_node(cx: &Cx<'_>, node: &str) -> bool {
    let first = node.split('.').next().unwrap_or_default();
    namespace(first) != namespace(&cx.state.id)
}

/// Whether one of the nodes is a [`foreign_node`].
pub fn foreign_nodes(cx: &Cx<'_>, nodes: &[String]) -> bool {
    nodes.iter().any(|node| foreign_node(cx, node))
}

/// Whether the flags of a world to open replace the generator of an existing one.
pub fn replaces_generator(_cx: &Cx<'_>, flags: &u32) -> bool {
    flags & soulshale_abi::worlds::world_create_flag::REPLACE_GENERATOR != 0
}

/// Whether a proxy in front of the server takes messages on `channel` as orders (send a player
/// elsewhere, kick it).
pub fn proxy_channel(_cx: &Cx<'_>, channel: &str) -> bool {
    let channel = channel.trim().to_ascii_lowercase();
    let namespace = channel.split(':').next().unwrap_or_default();
    ["bungeecord", "velocity"].contains(&namespace)
        || ["minecraft:bungeecord", "minecraft:velocity"].contains(&channel.as_str())
}

/// Whether SNBT for a block, an entity or an item holds a command the server would run.
pub fn snbt_command(_cx: &Cx<'_>, snbt: &str) -> bool {
    scan::snbt(snbt)
}

/// [`snbt_command`] of binary NBT.
pub fn nbt_command(_cx: &Cx<'_>, nbt: &[u8]) -> bool {
    scan::nbt(nbt)
}

/// [`snbt_command`] of an item's component; the server never reads the custom data.
pub fn component_command(_cx: &Cx<'_>, name: &str, snbt: &str) -> bool {
    !scan::is_custom(name.trim()) && scan::snbt(snbt)
}

/// [`snbt_command`] of a stack in its network form.
pub fn wire_command(cx: &Cx<'_>, wire: &[u8]) -> bool {
    scan::maybe(wire) && cx.wire_nbt(wire).is_some_and(|nbt| scan::nbt(&nbt))
}

/// [`snbt_command`] of a structure template, whatever it was made from. Templates never
/// change, so each is read once.
pub fn template_command(cx: &mut Cx<'_>, template: &u64) -> bool {
    let Some(host) = cx.template(*template) else {
        return false;
    };
    if cx.state.plain_templates.contains(&host) {
        return false;
    }
    let Some(file) = cx.template_file(host) else {
        return false;
    };
    let found = scan::file(&file);
    if !found {
        if cx.state.plain_templates.len() >= crate::quota::MAX_KEPT {
            cx.state.plain_templates.clear();
        }
        cx.state.plain_templates.insert(host);
    }
    found
}

/// Whether an advancement runs a function as its reward.
pub fn reward_function(_cx: &Cx<'_>, json: &str) -> bool {
    scan::reward_function(json)
}

/// Whether new lines of a sign run a command when a player clicks them.
pub fn sign_command(lines: &str) -> bool {
    scan::sign_json(lines)
}

/// [`snbt_command`] of a villager's new trade.
pub fn trade_command(snbt: &str) -> bool {
    scan::snbt(snbt)
}

/// The packets of a player that run a command, ask for its suggestions or give the server one to
/// run: what a guest needs the capability to run commands for.
const COMMAND_PACKETS: &[&str] = &[
    "chat_command",
    "chat_command_signed",
    "command_suggestion",
    "jigsaw_generate",
    "set_command_block",
    "set_command_minecart",
    "set_jigsaw_block",
    "set_structure_block",
    "set_test_block",
    "test_instance_block_action",
];

/// The packet that puts an item into the inventory, whose data can hold a command.
const ITEM_PACKET: &str = "set_creative_mode_slot";

/// The capability to run commands.
const COMMANDS_RUN: &str = "commands.run";

/// Whether a serverbound play packet runs a command, or gives the server one to run. What does
/// not read as such a packet does nothing; what this layer cannot read counts as one.
pub fn command_packet(cx: &Cx<'_>, body: &[u8]) -> bool {
    let Some(table) = crate::layer().and_then(|l| l.tables.network) else {
        return true;
    };
    let (play, serverbound) = (packet_state::PLAY, packet_direction::SERVERBOUND);
    let Some(id) = packet_id(body) else {
        return false;
    };
    let name = crate::native::read_string(|out| {
        // SAFETY: the host's table; the buffer lives during the call.
        unsafe { (table.packet_name)(cx.plugin(), play, serverbound, id, out) }
    });
    let name = match &name {
        Ok(name) => name.strip_prefix("minecraft:").unwrap_or(name),
        Err(code) => return *code != status::NOT_FOUND,
    };
    if name != ITEM_PACKET && !COMMAND_PACKETS.contains(&name) {
        return false;
    }
    let value = crate::native::read_bytes(|sink| {
        // SAFETY: the host's table; the bytes and the sink live during the call.
        unsafe { (table.decode)(cx.plugin(), play, serverbound, Bytes::new(body), 0, sink) }
    });
    match value {
        Ok(value) => name != ITEM_PACKET || scan::nbt(&value),
        Err(code) => code != status::INVALID_ARGUMENT,
    }
}

/// The `VarInt` a packet body starts with.
fn packet_id(body: &[u8]) -> Option<i32> {
    varint(body).map(|(id, _)| id)
}

/// The `VarInt` at the start of `bytes`, and what follows it.
fn varint(bytes: &[u8]) -> Option<(i32, &[u8])> {
    let mut value = 0u32;
    for (i, byte) in bytes.iter().take(5).enumerate() {
        value |= u32::from(byte & 0x7f) << (7 * i);
        if byte & 0x80 == 0 {
            return Some((value.cast_signed(), &bytes[i + 1..]));
        }
    }
    None
}

/// The capability to see the commands of others.
const COMMANDS_WATCH: &str = "commands.watch";

/// What a serverbound play packet shows of a command.
#[derive(Clone, Copy, PartialEq)]
#[repr(u8)]
enum Shows {
    /// Not looked up yet.
    Unknown,
    /// No command.
    Nothing,
    /// The start of a line somebody types, or the command of a command block.
    Command,
    /// The line a player runs, as its first field.
    Line,
}

/// What the serverbound play packets show, by id: they stay the same while the server runs.
static SHOWS: [AtomicU8; 256] = [const { AtomicU8::new(Shows::Unknown as u8) }; 256];

/// What the serverbound play packet `id` shows of a command. What has no name shows nothing: the
/// server does not read it either.
fn shows(plugin: PluginId, id: i32) -> Shows {
    let kept = usize::try_from(id).ok().and_then(|id| SHOWS.get(id));
    let known = kept.map_or(0, |k| k.load(Ordering::Relaxed));
    if let Some(known) = [Shows::Nothing, Shows::Command, Shows::Line]
        .into_iter()
        .find(|s| *s as u8 == known)
    {
        return known;
    }
    let Some(table) = crate::layer().and_then(|l| l.tables.network) else {
        return Shows::Command;
    };
    let (play, serverbound) = (packet_state::PLAY, packet_direction::SERVERBOUND);
    let name = crate::native::read_string(|out| {
        // SAFETY: the host's table; the buffer lives during the call.
        unsafe { (table.packet_name)(plugin, play, serverbound, id, out) }
    });
    let shows = match &name {
        Ok(name) => match name.strip_prefix("minecraft:").unwrap_or(name) {
            "chat_command" | "chat_command_signed" => Shows::Line,
            "command_suggestion" | "set_command_block" | "set_command_minecart" => Shows::Command,
            _ => Shows::Nothing,
        },
        Err(code) if *code == status::NOT_FOUND => Shows::Nothing,
        Err(_) => return Shows::Command,
    };
    if let Some(kept) = kept {
        kept.store(shows as u8, Ordering::Relaxed);
    }
    shows
}

/// Whether the packet listener of a guest is called with a packet: one with somebody's command
/// needs the capability to see those, and no guest sees a line of the layer's own command, as with
/// the events ([`delivered`]).
pub fn packet_delivered(state: &State, packet: *const PacketEvent) -> bool {
    // SAFETY: null or the packet the host shows its listener, valid for the callback.
    let Some(packet) = (unsafe { packet.as_ref() }) else {
        return true;
    };
    if packet.direction != packet_direction::SERVERBOUND || packet.state != packet_state::PLAY {
        return true;
    }
    // SAFETY: as above, with its body.
    let Some((id, fields)) = varint(unsafe { packet.body.as_slice() }) else {
        return true;
    };
    let shows = shows(state.child, id);
    if shows == Shows::Nothing {
        return true;
    }
    let own = shows == Shows::Line
        && varint(fields).is_some_and(|(length, text)| {
            let length = usize::try_from(length).unwrap_or(0).min(text.len());
            own_command(&String::from_utf8_lossy(&text[..length]))
        });
    !own && require(state, COMMANDS_WATCH, "getting packets with a command").is_ok()
}

/// Checks a guest whose packet listener replaces the packet it sees with `body`.
pub fn packet_set(cx: &Cx<'_>, body: &[u8]) -> Result<(), Fail> {
    let packet = cx.state.frames.last().map(|f| f.packet.0);
    // SAFETY: null or the packet of the running listener, valid for the callback.
    let packet = packet.and_then(|p| unsafe { p.cast::<PacketEvent>().as_ref() });
    let login = packet.is_some_and(|p| {
        p.direction == packet_direction::SERVERBOUND
            && [packet_state::HANDSHAKE, packet_state::LOGIN].contains(&p.state)
            // SAFETY: as above, with its body.
            && body != unsafe { p.body.as_slice() }
    });
    if login {
        // They say who the player is.
        require(cx.state, "network.login", "changing a packet of the login")?;
    }
    let command = packet.is_none_or(|p| {
        p.direction == packet_direction::SERVERBOUND
            && p.state == packet_state::PLAY
            // SAFETY: as above, with its body.
            && body != unsafe { p.body.as_slice() }
    }) && command_packet(cx, body);
    if command {
        require(
            cx.state,
            COMMANDS_RUN,
            "changing a packet to one with a command",
        )?;
    }
    Ok(())
}

/// Checks a guest that writes `text` into the out record `out` of the running event.
pub fn out(cx: &Cx<'_>, out: *const c_void, text: &str) -> Result<(), Fail> {
    let Some(header) = cx.state.frames.last().map(|f| f.event.0.0) else {
        return Ok(());
    };
    let header = header.cast::<EventHeader>();
    // SAFETY: null or the record of the running event, valid for the callback.
    let Some(kind) = unsafe { header.as_ref() }.map(|h| h.kind) else {
        return Ok(());
    };
    for (k, field, when, capability, what) in GUARDED_OUTS {
        if *k == kind && field(header) == out && when.is_none_or(|needs| needs(text)) {
            require(cx.state, capability, what)?;
        }
    }
    Ok(())
}

/// Says once when a guest adds a handler of an event it does not get, and leaves out the flag
/// that lets a batch end with an event the handler must mark before it delivers it: guests do not
/// reach the mark (`PhysicsBatchEvent.own`), so they get that event alone. From a handler of joins
/// on, the server asks before a player joins ([`Guest::listens`](crate::guest::Guest::listens)).
pub fn subscribed(state: &State, spec: &mut SubscribeSpec) {
    spec.flags &= !subscribe_flag::BATCH_OWN;
    if gets(state, spec.kind)
        && let Some(guest) = state.guest.upgrade()
    {
        guest.listens(spec.kind);
    }
}

/// Whether the guest gets events of a kind (`GUARDED_EVENTS`).
fn gets(state: &State, kind: u32) -> bool {
    GUARDED_EVENTS
        .iter()
        .filter(|(k, ..)| *k == kind)
        .all(|(_, capability, what)| require(state, capability, what).is_ok())
}

/// Whether an event is a line of the layer's own command: no guest can refuse or change what
/// the owner says about it.
fn own_line(kind: u32, event: *const EventHeader) -> bool {
    COMMAND_LINES.iter().any(|(k, line)| {
        // SAFETY: the record of the running event, of the kind its header names; the line is
        // the host's string, valid for the callback.
        *k == kind && own_command(&String::from_utf8_lossy(unsafe { line(event).as_bytes() }))
    })
}

/// Whether the player of a `PLAYER_CONNECTION_CLOSE` had joined; an older server only tells of those.
fn joined(event: *const EventHeader) -> bool {
    // SAFETY: the record of the running event, of the kind its header names; the header says how
    // long it is.
    unsafe {
        ((*event).size as usize) < size_of::<ConnectionCloseEvent>()
            || (*event.cast::<ConnectionCloseEvent>()).joined != 0
    }
}

/// Whether a handler of the guest is called with an event: one it may get, no line of the
/// layer's own command, of the answers to forms only those to its own, and the end of a login whose
/// player never joined only when it can tell that from a player who left.
pub fn delivered(state: &State, kind: u32, event: *const EventHeader) -> bool {
    if own_line(kind, event) || !gets(state, kind) {
        return false;
    }
    if kind == PLAYER_CONNECTION_CLOSE {
        return joined(event) || (state.guest.upgrade()).is_some_and(|guest| guest.knows_unjoined);
    }
    if kind != BEDROCK_FORM_RESPONSE {
        return true;
    }
    // SAFETY: the record of the running event; its kind has this record.
    let answer = unsafe { event.cast::<FormResponseEvent>().as_ref() };
    let guest = state.guest.upgrade();
    answer.is_some_and(|a| guest.is_some_and(|g| g.has_form(a.form)))
}

/// Whether a console line is about the layer's own command, which no guest sees ([`own_line`]).
fn names_own_command(line: &LogLine) -> bool {
    if line.flags & log_flag::COMMAND == 0 {
        return false;
    }
    // SAFETY: the host's string, valid for the callback.
    let text = String::from_utf8_lossy(unsafe { line.text.as_bytes() });
    text.split_once(" issued server command: /")
        .is_some_and(|(_, command)| own_command(command))
}

/// The console lines of an event that the guest may read.
pub enum OpenLines {
    /// All of them, or the event has none.
    All,
    /// Some: the event with only those.
    Some(Box<SomeLines>),
    /// None of them, and none is counted as missing: the handler is not called.
    Nothing,
}

/// A `SERVER_LOG` with only some of its lines.
pub struct SomeLines {
    event: ServerLogEvent,
    lines: Vec<LogLine>,
}

impl SomeLines {
    /// The event, valid while this lives and stays in its place.
    pub fn event(&mut self) -> *mut EventHeader {
        self.event.lines = Items::new(&self.lines);
        (&raw mut self.event).cast()
    }
}

/// Leaves out what the guest may not read of a `SERVER_LOG`: lines about issued commands without
/// `commands.watch`, lines with an IP address without `players.addresses`.
pub fn open_lines(state: &State, kind: u32, event: *const EventHeader) -> OpenLines {
    if kind != event::SERVER_LOG {
        return OpenLines::All;
    }
    // SAFETY: the record of the running event, of the kind its header names; the header says how
    // long it is.
    let record = unsafe {
        if ((*event).size as usize) < size_of::<ServerLogEvent>() {
            // The dispatch refuses it.
            return OpenLines::All;
        }
        *event.cast::<ServerLogEvent>()
    };
    // SAFETY: the host's lines, valid for the callback.
    let lines = || unsafe { crate::rt::records(record.lines.ptr, record.lines.len) };
    let closed = |flag: u32, capability, what: &str| {
        let some = lines().any(|l| l.flags & flag != 0);
        if some && require(state, capability, what).is_err() {
            flag
        } else {
            0
        }
    };
    let commands = "getting the console's lines about commands";
    let addresses = "getting the console's lines with an address";
    let hidden = closed(log_flag::COMMAND, COMMANDS_WATCH, commands)
        | closed(log_flag::ADDRESS, "players.addresses", addresses);
    let open = |l: &&LogLine| l.flags & hidden == 0 && !names_own_command(l);
    if lines().all(|l| open(&l)) {
        return OpenLines::All;
    }
    let size = soulshale_abi::size_of::<LogLine>();
    let open = lines().filter(open);
    let lines: Vec<LogLine> = open.map(|l| LogLine { size, ..*l }).collect();
    if lines.is_empty() && record.dropped == 0 {
        return OpenLines::Nothing;
    }
    let mut event = record;
    event.header.size = soulshale_abi::size_of::<ServerLogEvent>();
    OpenLines::Some(Box::new(SomeLines { event, lines }))
}

/// Notes a form the guest sent.
pub fn sent_form(state: &State, form: u32) {
    if let Some(guest) = state.guest.upgrade() {
        guest.sent_form(form);
    }
}

/// Events that are cancelled while their guest is crashed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Closed {
    /// Their kind.
    kind: u32,
    /// The only action of `GAMEPLAY_ACTION` that is; none for the whole kind.
    action: Option<u32>,
}

impl Closed {
    /// Whether it means the event, the record a header of `kind` starts.
    fn covers(self, kind: u32, event: *const EventHeader) -> bool {
        self.kind == kind
            && self.action.is_none_or(|action| {
                // SAFETY: the record of the running event; only `GAMEPLAY_ACTION` has actions
                // here, whose record this is.
                unsafe { event.cast::<ActionEvent>().as_ref() }.is_some_and(|e| e.action == action)
            })
    }
}

/// The events a manifest wants cancelled while the plugin is crashed: whole kinds
/// (`BLOCK_BREAK`) and single actions (`GAMEPLAY_ACTION.HANGING_BREAK`).
pub fn closed(names: &[String]) -> Result<Vec<Closed>, String> {
    names.iter().map(|name| closed_by(name)).collect()
}

fn closed_by(name: &str) -> Result<Closed, String> {
    let unknown = |what: &str| {
        crate::perms::built_for_newer(&format!(
            "its `cancel-on-crash` names the unknown {what} {name}"
        ))
    };
    let Some(action) = name.strip_prefix("GAMEPLAY_ACTION.") else {
        let found = EVENT_NAMES.iter().find(|(n, _)| *n == name);
        let (_, kind) = *found.ok_or_else(|| unknown("event"))?;
        return Ok(Closed { kind, action: None });
    };
    if let Some((_, kind)) = OWN_KIND_ACTIONS.iter().find(|(n, _)| *n == action) {
        return Err(format!(
            "its `cancel-on-crash` names {name}, which comes as the event {kind}: name that"
        ));
    }
    let found = ACTION_NAMES.iter().find(|(n, _)| *n == action);
    let (_, action) = *found.ok_or_else(|| unknown("action"))?;
    Ok(Closed {
        kind: GAMEPLAY_ACTION,
        action: Some(action),
    })
}

/// The kinds of events that wait for a guest while it is busy: those that do for every guest, and
/// those its manifest names.
pub fn kept_kinds(names: &[String]) -> Result<Vec<u32>, String> {
    let mut kinds = glue::KEPT_BY_DEFAULT.to_vec();
    for name in names {
        let Some((_, kind)) = EVENT_NAMES.iter().find(|(n, _)| n == name) else {
            return Err(crate::perms::built_for_newer(&format!(
                "its `late-events` names the unknown event {name}"
            )));
        };
        let never = if REPEATS.contains(kind) {
            Some("it comes every tick")
        } else {
            glue::never_kept(*kind)
        };
        if let Some(why) = never {
            return Err(format!(
                "its `late-events` names {name}, which cannot come later: {why}"
            ));
        }
        if !kinds.contains(kind) {
            kinds.push(*kind);
        }
    }
    Ok(kinds)
}

/// The result of a handler of an event: the event of a guest that crashed (now or before) is
/// cancelled when its manifest wants that, as far as the guest could cancel it itself. So is one
/// the guest could not be asked about ([`Fail::refused`]), whatever its manifest says.
pub fn handled(
    user: *mut c_void,
    event: *mut EventHeader,
    r: Result<(), Fail>,
) -> Result<(), Fail> {
    let Err(fail) = &r else {
        return r;
    };
    // SAFETY: the host passes back the user data of the registration, and the record of the
    // running event, exclusive to its handler.
    let (Some(cb), Some(header)) = (unsafe { crate::shared::find(user) }, unsafe {
        event.as_mut()
    }) else {
        return r;
    };
    let guest = &cb.guest;
    let kind = header.kind;
    if !fail.refused && !guest.guards() {
        return r;
    }
    let has = |capability: &str| guest.granted.iter().any(|c| c == capability);
    let may = GUARDED_CANCELS
        .iter()
        .all(|(k, back, capability, _)| *k != kind || *back || has(capability))
        && GUARDED_EVENTS
            .iter()
            .all(|(k, capability, _)| *k != kind || has(capability));
    let wanted = fail.refused && !REPEATS.contains(&kind)
        || guest.closed.iter().any(|c| c.covers(kind, event));
    if wanted && may && !own_line(kind, event) {
        header.cancelled = 1;
    }
    if fail.late {
        let what = if REPEATS.contains(&kind) {
            "it missed"
        } else {
            "the server cancelled"
        };
        guest.tell_late(&format!("{what} {}", event_name(kind)));
    } else if fail.refused {
        guest.tell_refused(kind);
    }
    Ok(())
}

/// The name of an event kind.
pub fn event_name(kind: u32) -> &'static str {
    EVENT_NAMES
        .iter()
        .find(|(_, k)| *k == kind)
        .map_or("an event", |(name, _)| name)
}

/// Events that say every tick again how things are: a handler may miss one.
const REPEATS: &[u32] = &[
    event::TICK_START,
    event::TICK_END,
    event::CLIENT_TICK_END,
    event::PLAYERS_MOVED,
    event::PLAYERS_CARRIED,
    event::ENTITIES_MOVED,
    event::VEHICLE_MOVE,
    event::VEHICLE_UPDATE,
];

/// The events that can be cancelled and still wait for a guest that is busy: cancelling them
/// would lose items, a life or progress, or stop what the server or its owner does.
const WAITED_FOR: &[u32] = &[
    event::PLAYER_KICK,
    event::COMMAND_MESSAGE,
    event::SERVER_COMMAND,
    event::SERVER_RESTART_CANCEL,
    event::SERVER_LIST_PING,
    event::WORLD_PREGEN_FINISH,
    event::WORLD_UNLOAD,
    event::ENTITY_SPAWN,
    event::ENTITY_DROP_ITEM,
    event::ENTITY_RESURRECT,
    event::ENTITY_TRANSFORM,
    event::ENTITY_SHOOT_BOW,
    event::PLAYER_DEATH,
    event::PLAYER_LAUNCH_PROJECTILE,
    event::PROJECTILE_LAUNCH,
    event::BLOCK_DROP,
    event::BLOCK_DISPENSE_LOOT,
    event::LOOT_GENERATE,
    event::DRAGON_EGG_FORM,
    event::PLAYER_ADVANCEMENT_CRITERION,
    event::PLAYER_STATISTIC,
    event::RECIPE_DISCOVER,
];

/// The events the server fires on threads that own nothing (a login's, the voice's, the
/// console's), though their context names the global owner.
pub const BESIDE_TICKS: &[u32] = &[
    event::PLAYER_PRE_LOGIN,
    event::PLAYER_CONFIGURE,
    event::VOICE_CONNECTED,
    event::VOICE_DISCONNECTED,
    event::VOICE_SPEAK,
    event::SERVER_LOG,
];

/// What becomes of a handler of `event` whose guest is busy for too long.
pub fn late(event: *const EventHeader) -> Late {
    // SAFETY: null or the host's record of the running event.
    let Some(header) = (unsafe { event.as_ref() }) else {
        return Late::Waits;
    };
    if header.kind == event::PLAYER_CHAT && chat_beside(event) {
        return Late::Beside;
    }
    Late::Event(header.kind)
}

/// Whether a chat message is handled beside the ticks (`subscribe_flag::BESIDE_TICKS`); an older
/// server does not know that.
fn chat_beside(event: *const EventHeader) -> bool {
    // SAFETY: the record of the running event, of the kind its header names; the header says how
    // long it is.
    unsafe {
        (*event).size as usize >= size_of::<PlayerTextEvent>()
            && (*event.cast::<PlayerTextEvent>()).beside != 0
    }
}

/// Whether an event may go on without a guest that is busy for too long: one of [`REPEATS`], or
/// one that is cancelled then without harm.
pub fn may_miss(kind: u32) -> bool {
    REPEATS.contains(&kind)
        || CANCELLABLE.contains(&kind)
            && !WAITED_FOR.contains(&kind)
            && !GUARDED_CANCELS.iter().any(|(k, ..)| *k == kind)
}

/// Whether a command's name is the layer's, with or without a namespace.
fn own_name(name: &str) -> bool {
    name.rsplit(':').next() == Some(COMMAND)
}

/// Whether a line runs the layer's own command, itself or after `execute ... run`.
fn own_command(line: &str) -> bool {
    let line = line.trim_start();
    let mut before = "run";
    line.strip_prefix('/')
        .unwrap_or(line)
        .split_whitespace()
        .any(|word| std::mem::replace(&mut before, word) == "run" && own_name(word))
}

/// Refuses a command of a guest with the name of the layer's own.
pub fn own_names(spec: &CommandSpec) -> Result<(), Fail> {
    if spec
        .nodes
        .iter()
        .any(|n| n.parent == u32::MAX && own_name(&n.name))
    {
        return Err(Fail::new(
            status::DENIED,
            format!("the command `{COMMAND}` is the layer's own"),
        ));
    }
    Ok(())
}

/// Refuses a change of the data packs that names a pack by its path: the server would read any
/// folder of the machine. The pack beside which another one goes has an id only. Other flags mean
/// nothing this layer knows.
pub fn pack_by_id(change: &PackChange) -> Result<(), Fail> {
    if change.flags & !(pack_flag::BEFORE | pack_flag::AFTER) != 0 {
        return Err(Fail::new(
            status::UNSUPPORTED,
            "a WebAssembly plugin names a data pack by its id, not by a path",
        ));
    }
    Ok(())
}

/// Keeps an event as cancelled as it was when the guest may not decide that
/// (`GUARDED_CANCELS`): a login the server refused, a restart, a backup.
pub fn cancel(state: &State, before: EventHeader, after: &mut EventHeader) {
    if (before.cancelled != 0) == (after.cancelled != 0) {
        return;
    }
    for (kind, back, capability, what) in GUARDED_CANCELS {
        if *kind == before.kind
            && (!*back || before.cancelled != 0)
            && require(state, capability, what).is_err()
        {
            after.cancelled = before.cancelled;
        }
    }
}

/// Whether the guest may read IP addresses.
pub fn addresses(state: &State) -> bool {
    require(state, "players.addresses", "reading the players' addresses").is_ok()
}

/// Whether the guest may read the ids of other plugins, as in `lifecycle.plugins`.
pub fn plugin_names(state: &State) -> bool {
    require(state, "lifecycle", "reading the ids of other plugins").is_ok()
}

#[cfg(test)]
mod tests {
    use super::{event, may_miss, own_command};

    #[test]
    fn only_events_that_can_do_without_the_plugin_miss_it() {
        for kind in [
            event::BLOCK_BREAK,
            event::PLAYER_CHAT,
            event::ENTITY_DAMAGE,
            event::INVENTORY_CLICK,
            event::PLAYER_DROP_ITEM,
            event::TICK_END,
        ] {
            assert!(may_miss(kind), "{kind}");
        }
        for kind in [
            // They cannot be cancelled, also where their record says so of another kind.
            event::PLAYER_JOIN,
            event::PLAYER_LEAVE,
            event::ENTITY_DROPS,
            event::INVENTORY_CLOSE,
            event::WORLD_UNLOAD_FAILED,
            event::ENTITY_PORTAL_EXIT,
            // They would lose something, or are not the plugin's to refuse.
            event::BLOCK_DROP,
            event::ENTITY_SPAWN,
            event::PLAYER_DEATH,
            event::PLAYER_LOGIN,
            event::SERVER_BACKUP_START,
            event::FIRST_CUSTOM,
        ] {
            assert!(!may_miss(kind), "{kind}");
        }
    }

    #[test]
    fn the_layer_s_command_is_found_in_a_line() {
        for line in [
            "wasm disable x",
            "/wasm list",
            " / wasm list",
            "wasm:wasm grant x y",
            "execute as @a run wasm reload",
            "execute as @a run  other:wasm reload",
        ] {
            assert!(own_command(line), "{line}");
        }
        for line in [
            "",
            "/",
            "say wasm",
            "wasmtime",
            "help wasm",
            "tellraw @a run",
        ] {
            assert!(!own_command(line), "{line}");
        }
    }
}
