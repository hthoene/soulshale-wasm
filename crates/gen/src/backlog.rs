//! The events the layer may deliver later: while a background task of the guest runs, it keeps a
//! copy of such an event for the guest instead of letting the server wait (`backlog` in the layer).
//!
//! By then the server went on. So nothing a handler could decide may be in the record, no item
//! stack and no container: [`refused`] finds those by the ABI's definition, for every event kind
//! there is. Of the others the layer keeps the ones in [`BY_DEFAULT`] by itself; the rest only for a
//! plugin whose manifest names them (`late-events`), since a handler may use what is gone by then
//! (a dead mob, a player who left) or set what a player has already used (an inventory at the join).

use std::fmt::Write as _;

use crate::caps::GUARDED_CANCELS;
use crate::host::ENDS;
use crate::model::{EventKind, Field, Model, Ty};
use crate::names::{kebab, raw_ident, rust_snake};
use crate::rust::Gen;

/// The events that come later for every plugin: what they tell is over when they are fired, and
/// their handlers get everything with the record.
pub const BY_DEFAULT: &[&str] = &[
    "PLAYER_TOGGLE_SNEAK",
    "PLAYER_TOGGLE_SPRINT",
    "PLAYER_RESOURCE_PACK",
    "PLAYER_PLUGIN_MESSAGE",
    "PLAYER_CUSTOM_CLICK",
    "PLAYER_UNTRACK_ENTITY",
    "PLAYER_LOCALE_CHANGE",
    "PLAYER_CLIENT_OPTIONS",
    "PLAYER_CLIENT_LOADED",
    "PLAYER_INPUT",
    "PLAYER_USE_UNKNOWN_ENTITY",
    "PLAYER_RECIPE_BOOK_SETTINGS",
    "PLAYER_LEVEL_CHANGE",
    "VOICE_CONNECTED",
    "VOICE_DISCONNECTED",
    "VEHICLE_BLOCK_COLLISION",
    "BLOCK_BREAK_PROGRESS",
    "WORLD_LOAD_FAILED",
    "WORLD_UNLOAD_FAILED",
    "WORLD_SNAPSHOT_FINISH",
    "WORLD_OVERLOAD",
    "SPAWN_CHANGE",
    "DIFFICULTY_CHANGE",
    "CHUNKS_SAVED",
    "PLAYERS_SAVED",
    "SERVER_BACKUP_FINISH",
    "COOKIE_RESPONSE",
    "BEDROCK_FORM_RESPONSE",
    "PERMISSIONS_CHANGED",
    "RESOURCES_RELOADED",
    "RESOURCES_RELOAD_FINISH",
    "ECONOMY_PAYMENTS_SAVED",
    "HANDLERS_CHANGED",
];

/// Events that never come later although their records say nothing against it.
const NEVER: &[(&str, &str)] = &[
    (
        "WORLD_INIT",
        "its handlers set what holds from the world's first chunk on",
    ),
    (
        "SERVER_LOG",
        "it comes with every line, also with those about what waits",
    ),
];

/// Why an event can never come later; none when it can.
pub fn refused(model: &Model, event: &EventKind) -> Option<String> {
    if let Some((_, why)) = NEVER.iter().find(|(name, _)| *name == event.name) {
        return Some((*why).to_owned());
    }
    if event.excluded.is_some() {
        return Some("guests do not get it".to_owned());
    }
    if event.cancellable || GUARDED_CANCELS.iter().any(|(name, ..)| *name == event.name) {
        return Some("a handler can cancel it".to_owned());
    }
    let Some(record) = model.records.get(&event.record) else {
        return Some("it has no record".to_owned());
    };
    record
        .fields
        .iter()
        .chain(&record.late)
        .find_map(|f| decides(model, f).map(|why| format!("`{}` {why}", f.name)))
}

/// Why a field lets a handler decide something, or needs something of the server.
fn decides(model: &Model, field: &Field) -> Option<&'static str> {
    let docs = field.docs.join(" ").to_lowercase();
    if docs.contains("changeable") {
        return Some("is the handler's to change");
    }
    // `cancellable for flight` in a record of several kinds: the kind's own documentation counts.
    if field.name == "header"
        && docs.contains("cancellable")
        && !docs.contains("not cancellable")
        && !docs.contains("cancellable for ")
    {
        return Some("can be cancelled");
    }
    kept(model, &field.ty)
}

/// Why the layer cannot keep a value of the type.
fn kept(model: &Model, t: &Ty) -> Option<&'static str> {
    match t {
        // A replacement of a text the server shows: too late it changes nothing.
        Ty::Out(o) if o == "TextOut" => None,
        Ty::Out(_) | Ty::ListMut(_) | Ty::Slot(_) => Some("is the handler's to change"),
        Ty::Handle(_) => Some("is a handle of the server"),
        Ty::User | Ty::Callback { .. } | Ty::Ptr(_) => Some("points into the server"),
        Ty::List(inner) => match &**inner {
            Ty::List(_) => Some("is a list of lists"),
            inner => kept(model, inner),
        },
        Ty::Record(r) => {
            let Some(r) = model.records.get(r) else {
                return Some("is of an unknown type");
            };
            let mut fields = r.fields.iter().chain(&r.late);
            fields.find_map(|f| kept(model, &f.ty))
        }
        _ => None,
    }
}

/// Whether a value of the type points to something that has to be copied.
fn points(model: &Model, t: &Ty) -> bool {
    match t {
        Ty::Str | Ty::Bytes | Ty::List(_) | Ty::Out(_) => true,
        Ty::Record(r) => model
            .records
            .get(r)
            .is_some_and(|r| r.fields.iter().chain(&r.late).any(|f| points(model, &f.ty))),
        _ => false,
    }
}

/// Whether the records of a list of `r` are their `size` bytes apart.
fn starts_with_size(model: &Model, r: &str) -> bool {
    let first = model.records.get(r).and_then(|r| r.fields.first());
    first.is_some_and(Field::is_size)
}

/// The statements that let the place `e` point to copies.
fn copy(model: &Model, t: &Ty, e: &str, out: &mut String) {
    match t {
        Ty::Str => {
            let _ = write!(out, "{e} = k.text({e}); ");
        }
        Ty::Bytes => {
            let _ = write!(out, "{e} = k.bytes({e}); ");
        }
        Ty::Out(_) => {
            let _ = write!(out, "{e} = backlog::no_text({e}); ");
        }
        Ty::List(inner) => {
            let mut each = String::new();
            copy(model, inner, "(*v)", &mut each);
            let list = match &**inner {
                // Those of a newer server are longer than the copies.
                Ty::Record(r) if starts_with_size(model, r) => "records",
                _ => "list",
            };
            let _ = write!(out, "{e} = k.{list}({e}, |v, k| {{ {each}}}); ");
        }
        Ty::Record(r) if points(model, t) => {
            for f in model
                .records
                .get(r)
                .iter()
                .flat_map(|r| r.fields.iter().chain(&r.late))
            {
                copy(model, &f.ty, &format!("{e}.{}", raw_ident(&f.name)), out);
            }
        }
        _ => {}
    }
}

/// `KEPT_BY_DEFAULT`, `never_kept` and `keep_event`.
///
/// # Errors
/// An event of [`BY_DEFAULT`] that cannot come later, or has a text its handler replaces.
pub fn host(g: &Gen<'_>, out: &mut String) -> Result<(), String> {
    let model = g.model;
    let mut default = Vec::new();
    for name in BY_DEFAULT {
        let event = model
            .events
            .iter()
            .find(|e| e.name == *name)
            .ok_or_else(|| format!("BY_DEFAULT: no event {name}"))?;
        if let Some(why) = refused(model, event) {
            return Err(format!("BY_DEFAULT: {name} cannot come later: {why}"));
        }
        let record = model.records.get(&event.record);
        let mut fields = record.iter().flat_map(|r| r.fields.iter().chain(&r.late));
        if fields.any(|f| matches!(f.ty, Ty::Out(_))) {
            return Err(format!("BY_DEFAULT: a handler of {name} replaces a text"));
        }
        default.push(event.kind.to_string());
    }
    let _ = writeln!(
        out,
        "/// The events that wait for every guest that is busy, instead of the server.\npub const KEPT_BY_DEFAULT: &[u32] = &[{}];\n",
        default.join(", ")
    );
    let _ = writeln!(
        out,
        "/// Why an event never waits for a guest; none for one that may.\npub fn never_kept(kind: u32) -> Option<&'static str> {{\n    match kind {{"
    );
    for event in &model.events {
        match refused(model, event) {
            None => {
                let _ = writeln!(out, "        {} => None,", event.kind);
            }
            Some(why) => {
                let _ = writeln!(out, "        {} => Some({why:?}),", event.kind);
            }
        }
    }
    let _ = writeln!(
        out,
        "        _ => Some(\"it is an event of a plugin\"),\n    }}\n}}\n"
    );
    let _ = writeln!(
        out,
        "/// A copy of the record of an event that may wait; none of any other, and none of a record\n/// older than this layer's.\n#[allow(unused_variables)]\npub fn keep_event(event: *const soulshale_abi::EventHeader) -> Option<backlog::Kept> {{\n    let kind = unsafe {{ event.as_ref() }}?.kind;\n    match kind {{"
    );
    for name in &model.event_records {
        let kinds: Vec<String> = model
            .events
            .iter()
            .filter(|e| e.record == *name && refused(model, e).is_none())
            .map(|e| e.kind.to_string())
            .collect();
        if kinds.is_empty() {
            continue;
        }
        let mut body = String::new();
        copy(model, &Ty::Record(name.clone()), "n", &mut body);
        let _ = writeln!(
            out,
            "        {} => unsafe {{ backlog::Kept::of::<{}>(event.cast(), |n, k| {{ {body}}}) }},",
            kinds.join(" | "),
            g.native_record(name)
        );
    }
    let _ = writeln!(out, "        _ => None,\n    }}\n}}\n");
    keep_ends(g, out)
}

/// `keep_trim_done` and the like: the end of a job ([`ENDS`]) waits as an event does.
fn keep_ends(g: &Gen<'_>, out: &mut String) -> Result<(), String> {
    for (callback, record) in ENDS {
        let ty = Ty::Record((*record).to_owned());
        if let Some(why) = kept(g.model, &ty) {
            return Err(format!("{record} cannot come later: it {why}"));
        }
        let mut body = String::new();
        copy(g.model, &ty, "n", &mut body);
        let native = g.native_record(record);
        let (keep, call) = (rust_snake(&kebab(record)), rust_snake(&kebab(callback)));
        let _ = writeln!(
            out,
            "/// A copy of a `{record}` with the call that delivers it; none of one older than this layer's.\n#[allow(unused_variables)]\npub fn keep_{keep}(done: *const {native}) -> Option<backlog::End> {{\n    let kept = unsafe {{ backlog::Kept::of::<{native}>(done.cast(), |n, k| {{ {body}}}) }}?;\n    Some(backlog::End::new(kept, |e, index, user, done| call::{call}(e, index, user, done.cast())))\n}}\n"
        );
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "a test: a failed step fails it")]
mod tests {
    use super::*;

    /// The events that decide about items, a life or progress never come later, whatever a
    /// manifest says, and only what an author has to choose is left out of the default.
    #[test]
    fn what_a_handler_decides_never_comes_later() {
        let model = Model::build().expect("the model");
        let may = |name: &str| {
            let event = model.events.iter().find(|e| e.name == name);
            refused(&model, event.expect(name)).is_none()
        };
        for name in [
            "ENTITY_DROPS",
            "ENTITY_DYING",
            "PLAYER_DEATH",
            "BLOCK_DROP",
            "BLOCK_BREAK_BLOCK",
            "LOOT_GENERATE",
            "BLOCK_DISPENSE_LOOT",
            "EXPLOSION_BLOCKS",
            "CRAFT_PREPARE",
            "FURNACE_EXTRACT",
            "ITEM_CRAFTED",
            "ENTITY_SPAWN",
            "BLOCK_EXP",
            "PLAYER_EXP_CHANGE",
            "INVENTORY_SLOT_CHANGE",
            "PLAYER_LOGIN",
            "PLAYER_PRE_LOGIN",
            "WORLD_INIT",
            "WORLD_UNLOAD",
        ] {
            assert!(!may(name), "{name}");
        }
        for name in [
            "PLAYER_JOIN",
            "PLAYER_LEAVE",
            "PLAYER_RESPAWN",
            "PLAYER_CHANGE_WORLD",
            "ENTITY_DEATH",
        ] {
            assert!(may(name) && !BY_DEFAULT.contains(&name), "{name}");
        }
        // No record with a stack, a container or a value to change, and nothing to cancel.
        for event in model.events.iter().filter(|e| may(&e.name)) {
            assert!(!event.cancellable, "{}", event.name);
            let record = model.records.get(&event.record).expect("a record");
            for f in record.fields.iter().chain(&record.late) {
                assert!(!f.ty.has_handle(&model), "{}.{}", event.name, f.name);
                assert!(!matches!(f.ty, Ty::ListMut(_)), "{}.{}", event.name, f.name);
            }
        }
    }
}
