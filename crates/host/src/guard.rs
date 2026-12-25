//! The calls and changes that need a capability beyond that of their function, depending on
//! what a guest passes (the generator's `GUARDED` and `GUARDED_OUTS`), and the answer to a
//! guest that lacks one: `DENIED`, with one line in the console that says how to give it.

use core::ffi::c_void;

use soulshale_abi::events::event::{BEDROCK_FORM_RESPONSE, GAMEPLAY_ACTION};
use soulshale_abi::events::subscribe_flag;
use soulshale_abi::events::{ActionEvent, FormResponseEvent};
use soulshale_abi::{EventHeader, Str, status};

use crate::glue::{
    ACTION_NAMES, COMMAND_LINES, CommandSpec, EVENT_NAMES, Error, GUARDED_CANCELS, GUARDED_EVENTS,
    GUARDED_OUTS, OWN_KIND_ACTIONS, SubscribeSpec,
};
use crate::rt::{Cx, Fail};
use crate::scan;
use crate::state::State;

/// Reads an out field of the event record a header starts.
pub type OutField = fn(*const EventHeader) -> *const c_void;

/// Reads the command line of the event record a header starts.
pub type Line = fn(*const EventHeader) -> Str;

/// The layer's own command.
const COMMAND: &str = "wasm";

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
/// reach the mark (`PhysicsBatchEvent.own`), so they get that event alone.
pub fn subscribed(state: &State, spec: &mut SubscribeSpec) {
    spec.flags &= !subscribe_flag::BATCH_OWN;
    let _ = gets(state, spec.kind);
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

/// Whether a handler of the guest is called with an event: one it may get, no line of the
/// layer's own command, and of the answers to forms only those to its own.
pub fn delivered(state: &State, kind: u32, event: *const EventHeader) -> bool {
    if own_line(kind, event) || !gets(state, kind) {
        return false;
    }
    if kind != BEDROCK_FORM_RESPONSE {
        return true;
    }
    // SAFETY: the record of the running event; its kind has this record.
    let answer = unsafe { event.cast::<FormResponseEvent>().as_ref() };
    let guest = state.guest.upgrade();
    answer.is_some_and(|a| guest.is_some_and(|g| g.has_form(a.form)))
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
        format!("its `cancel-on-crash` names the unknown {what} {name} (built for a newer layer?)")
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
    let wanted = fail.refused || guest.closed.iter().any(|c| c.covers(kind, event));
    if wanted && may && !own_line(kind, event) {
        header.cancelled = 1;
    }
    if fail.refused {
        guest.tell_refused(kind);
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::own_command;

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
