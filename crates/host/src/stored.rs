//! The names under which a guest keeps values and attribute modifiers on entities and block entities.
//!
//! A name without a namespace gets the id of the plugin whose callback runs. A guest starts, stops
//! and hears what came late in callbacks of the layer ([`crate::rt::as_guest`]): there layers up to
//! 0.1.6 let the server name them after the layer (`wasm:points`), so guests shared them and did not
//! find them in their own tasks and events. The layer now writes the guest's id itself, whatever the
//! server's version, and gives a guest what it kept under the old name when it first asks for it in
//! such a callback. The old value stays, as it may be another guest's too; a mark beside it says
//! which guest has its own since, else a value the guest removed would come back.

use soulshale_abi::blocks::Blocks;
use soulshale_abi::entities::{AttributeModifier, Entities};
use soulshale_abi::{
    BlockPos, Bytes, Ctx, DataValue, Key, ListSink, Status, Str, Uuid, WorldHandle, data_type,
    status,
};

use crate::rt::{Cx, Fail};

/// The namespace of the names the server gave in callbacks of the layer: its plugin id.
const LAYER: &str = "wasm";

/// What a guest does with a value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Use {
    /// It reads it.
    Read,
    /// It sets it.
    Set,
    /// It removes it.
    Remove,
}

/// The values of one entity or block entity.
struct Holder<'a> {
    data: &'a dyn Fn(Str, *const ListSink<DataValue>) -> Status,
    set: &'a dyn Fn(Str, *const DataValue) -> Status,
}

impl Holder<'_> {
    /// The value of `key`; none when there is none or it cannot be read here.
    fn get(&self, key: &str) -> Option<(u32, Vec<u8>)> {
        let mut found = None;
        crate::native::read_list(
            |sink| (self.data)(Str::new(key), sink),
            |value: &DataValue| {
                // SAFETY: the host's bytes are valid during the call.
                let bytes = unsafe { crate::rt::slice(value.bytes.ptr, value.bytes.len) };
                found = Some((value.kind, bytes.to_vec()));
            },
        )
        .ok()?;
        found
    }

    fn set(&self, key: &str, kind: u32, bytes: &[u8]) -> Result<(), Status> {
        let value = DataValue {
            kind,
            bytes: Bytes::new(bytes),
        };
        match (self.set)(Str::new(key), &raw const value) {
            status::OK => Ok(()),
            s => Err(s),
        }
    }

    /// Gives `guest` its own value of `key` when it only has the one under the old name.
    fn adopt(&self, guest: &str, own: &str, key: &str) -> Result<(), Status> {
        let Some((kind, bytes)) = self.get(&format!("{LAYER}:{key}")) else {
            return Ok(());
        };
        // Hashed: with both names it could be too long.
        let mark = crate::sha256_hex(format!("{guest}:{key}").as_bytes());
        let mark = format!("{LAYER}:moved/{mark}");
        if self.get(&mark).is_some() {
            return Ok(());
        }
        if self.get(own).is_none() {
            self.set(own, kind, &bytes)?;
        }
        self.set(&mark, data_type::BYTE, &[1])
    }

    /// The key of `guest` for `key`, which has no namespace.
    fn own(&self, guest: &str, key: &str, what: Use) -> Result<String, Status> {
        let own = format!("{guest}:{key}");
        match (self.adopt(guest, &own, key), what) {
            // Nothing could say that it is gone.
            (Err(s), Use::Remove) => Err(s),
            (Err(_), Use::Read) if self.get(&own).is_none() => Ok(format!("{LAYER}:{key}")),
            _ => Ok(own),
        }
    }
}

/// The guest's id and the context when the server may name `name` after the layer: in a callback of
/// it, for a name without a namespace.
fn unnamed(cx: &Cx<'_>, name: &str) -> Option<(String, Ctx)> {
    let ctx = cx.layers_ctx()?;
    if name.contains(':') {
        return None;
    }
    Some((cx.state.guest.upgrade()?.id.to_string(), ctx))
}

fn key(
    cx: &Cx<'_>,
    holder: &Holder<'_>,
    guest: &str,
    key: &str,
    what: Use,
) -> Result<String, Fail> {
    holder.own(guest, key, what).map_err(|s| {
        let failed = cx.status(s).err();
        failed.unwrap_or_else(|| Fail::new(s, "the value cannot be removed"))
    })
}

/// The key under which the guest's value `name` of an entity is.
pub fn entity_key(
    cx: &Cx<'_>,
    t: &Entities,
    entity: Uuid,
    name: String,
    what: Use,
) -> Result<String, Fail> {
    let Some((guest, ctx)) = unnamed(cx, &name) else {
        return Ok(name);
    };
    let holder = Holder {
        // SAFETY: the host's table, with the running callback's context.
        data: &|key, sink| unsafe { (t.data)(ctx, entity, key, sink) },
        // SAFETY: as above.
        set: &|key, value| unsafe { (t.set_data)(ctx, entity, key, value) },
    };
    key(cx, &holder, &guest, &name, what)
}

/// The key under which the guest's value `name` of the block entity at `pos` is.
pub fn block_key(
    cx: &Cx<'_>,
    t: &Blocks,
    (world, pos): (WorldHandle, BlockPos),
    name: String,
    what: Use,
) -> Result<String, Fail> {
    let Some((guest, ctx)) = unnamed(cx, &name) else {
        return Ok(name);
    };
    let holder = Holder {
        // SAFETY: the host's table, with the running callback's context.
        data: &|key, sink| unsafe { (t.data)(ctx, world, pos, key, sink) },
        // SAFETY: as above.
        set: &|key, value| unsafe { (t.set_data)(ctx, world, pos, key, value) },
    };
    key(cx, &holder, &guest, &name, what)
}

/// The id under which the guest adds or removes the modifier `id` of an entity's attribute. One under
/// the old name goes, else its bonus would count twice; `removes` names that one when it is the only
/// one.
pub fn modifier_id(
    cx: &Cx<'_>,
    t: &Entities,
    (entity, attribute): (Uuid, Key),
    id: String,
    removes: bool,
) -> String {
    let Some((guest, ctx)) = unnamed(cx, &id) else {
        return id;
    };
    let (own, old) = (format!("{guest}:{id}"), format!("{LAYER}:{id}"));
    let (mut has_own, mut has_old) = (false, false);
    let read = crate::native::read_list(
        // SAFETY: the host's table, with the running callback's context.
        |sink| unsafe { (t.modifiers)(ctx, entity, attribute, sink) },
        |modifier: &AttributeModifier| {
            // SAFETY: the host's text is valid during the call.
            let id = unsafe { modifier.id.to_str() };
            has_own |= id == Some(&own);
            has_old |= id == Some(&old);
        },
    );
    if read.is_err() || !has_old {
        return own;
    }
    if removes && !has_own {
        return old;
    }
    // SAFETY: as above.
    let _ = unsafe { (t.remove_modifier)(ctx, entity, attribute, Str::new(&old)) };
    own
}
