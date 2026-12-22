//! The calls and changes that need a capability beyond that of their function, depending on
//! what a guest passes (the generator's `GUARDED` and `GUARDED_OUTS`), and the answer to a
//! guest that lacks one: `DENIED`, with one line in the console that says how to give it.

use core::ffi::c_void;

use soulshale_abi::events::event;
use soulshale_abi::{EventHeader, status};

use crate::glue::{Error, GUARDED_CANCELS, GUARDED_OUTS, SubscribeSpec};
use crate::rt::{Cx, Fail};
use crate::state::State;

/// Reads an out field of the event record a header starts.
pub type OutField = fn(*const EventHeader) -> *const c_void;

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

/// Checks a guest that writes into the out record `out` of the running event.
pub fn out(cx: &Cx<'_>, out: *const c_void) -> Result<(), Fail> {
    let Some(header) = cx.state.frames.last().map(|f| f.event.0.0) else {
        return Ok(());
    };
    let header = header.cast::<EventHeader>();
    // SAFETY: null or the record of the running event, valid for the callback.
    let Some(kind) = unsafe { header.as_ref() }.map(|h| h.kind) else {
        return Ok(());
    };
    for (k, field, capability, what) in GUARDED_OUTS {
        if *k == kind && field(header) == out {
            require(cx.state, capability, what)?;
        }
    }
    Ok(())
}

/// Keeps an event as cancelled as it was when the guest may not decide that
/// (`GUARDED_CANCELS`): a login the server refused, a command of the console, a restart.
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

/// Whether a subscription gets the cookies of players' clients.
pub fn cookie_event(_cx: &Cx<'_>, spec: &SubscribeSpec) -> bool {
    spec.kind == event::COOKIE_RESPONSE
}
