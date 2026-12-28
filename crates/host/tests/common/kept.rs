//! The values and attribute modifiers plugins keep on an entity or block entity, as the server keeps
//! them: a name without a namespace gets the id of the plugin the call counts for.

use soulshale_abi::blocks::Blocks;
use soulshale_abi::entities::AttributeModifier;
use soulshale_abi::{
    BlockPos, Bytes, Ctx, DataValue, Key, ListSink, Status, Str, Uuid, WorldHandle, status,
};

use super::says::caller;
use super::{fake, host, text};

/// The full name of `name`.
fn full(name: Str) -> String {
    let name = text(name);
    if name.contains(':') {
        return name;
    }
    let (caller, host) = (caller(), host());
    let child = host.children.iter().find(|c| c.id == caller);
    format!("{}:{name}", child.map_or("wasm", |c| &c.name))
}

fn give<T>(out: *const ListSink<T>, item: &T) {
    // SAFETY: the caller's sink.
    unsafe { ((*out).push)((*out).state, item) };
}

fn read(holder: String, key: Str, out: *const ListSink<DataValue>) -> Status {
    let key = full(key);
    let value = host().kept.get(&(holder, key)).cloned();
    let Some((kind, bytes)) = value else {
        return status::NOT_FOUND;
    };
    let bytes = Bytes::new(&bytes);
    give(out, &DataValue { kind, bytes });
    status::OK
}

fn write(holder: String, key: Str, value: *const DataValue) -> Status {
    // SAFETY: the caller's value.
    let value = unsafe { &*value };
    // SAFETY: as above.
    let bytes = unsafe { value.bytes.as_slice() }.to_vec();
    let key = full(key);
    host().kept.insert((holder, key), (value.kind, bytes));
    status::OK
}

fn remove(holder: String, key: Str) -> Status {
    let key = full(key);
    host().kept.remove(&(holder, key));
    status::OK
}

fn entity(uuid: Uuid) -> String {
    format!("entity {}", uuid.to_u128())
}

fn block(world: WorldHandle, pos: BlockPos) -> String {
    format!("block {} {} {} {}", world.index, pos.x, pos.y, pos.z)
}

pub unsafe extern "C" fn data(
    _: Ctx,
    e: Uuid,
    key: Str,
    out: *const ListSink<DataValue>,
) -> Status {
    read(entity(e), key, out)
}

pub unsafe extern "C" fn set_data(_: Ctx, e: Uuid, key: Str, value: *const DataValue) -> Status {
    write(entity(e), key, value)
}

pub unsafe extern "C" fn remove_data(_: Ctx, e: Uuid, key: Str) -> Status {
    remove(entity(e), key)
}

unsafe extern "C" fn block_data(
    _: Ctx,
    world: WorldHandle,
    pos: BlockPos,
    key: Str,
    out: *const ListSink<DataValue>,
) -> Status {
    read(block(world, pos), key, out)
}

unsafe extern "C" fn set_block_data(
    _: Ctx,
    world: WorldHandle,
    pos: BlockPos,
    key: Str,
    value: *const DataValue,
) -> Status {
    write(block(world, pos), key, value)
}

unsafe extern "C" fn remove_block_data(
    _: Ctx,
    world: WorldHandle,
    pos: BlockPos,
    key: Str,
) -> Status {
    remove(block(world, pos), key)
}

/// The modifiers of Alex; every attribute has the same.
pub unsafe extern "C" fn modifiers(
    _: Ctx,
    _: Uuid,
    _: Key,
    out: *const ListSink<AttributeModifier>,
) -> Status {
    let all = host().modifiers.clone();
    for (id, amount) in &all {
        let (id, amount) = (Str::new(id), *amount);
        give(
            out,
            &AttributeModifier {
                id,
                amount,
                operation: 0,
            },
        );
    }
    status::OK
}

pub unsafe extern "C" fn add_modifier(
    _: Ctx,
    _: Uuid,
    _: Key,
    modifier: *const AttributeModifier,
) -> Status {
    // SAFETY: the caller's record.
    let modifier = unsafe { &*modifier };
    let id = full(modifier.id);
    let mut host = host();
    if host.modifiers.iter().any(|(has, _)| *has == id) {
        return status::INVALID_ARGUMENT;
    }
    host.modifiers.push((id, modifier.amount));
    status::OK
}

pub unsafe extern "C" fn remove_modifier(_: Ctx, _: Uuid, _: Key, id: Str) -> Status {
    let id = full(id);
    let mut host = host();
    let before = host.modifiers.len();
    host.modifiers.retain(|(has, _)| *has != id);
    if host.modifiers.len() == before {
        return status::NOT_FOUND;
    }
    status::OK
}

pub static BLOCKS: Blocks = Blocks {
    data: block_data,
    set_data: set_block_data,
    remove_data: remove_block_data,
    ..fake::f_blocks::TABLE
};
