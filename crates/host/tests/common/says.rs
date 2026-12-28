//! What each plugin says about pushing the player Alex, as the server keeps it: for the plugin the
//! call counts for.

use soulshale_abi::entities::{Entities, prop};
use soulshale_abi::{Ctx, OutParam, PluginId, Status, Uuid, Value, status, value_tag};

use super::{LAYER, fake, host, kept};

/// The calls through the context of the layer's callback count for `child` from now on.
pub unsafe extern "C" fn speak_for(_ctx: Ctx, child: PluginId) -> Status {
    host().speaks = (child != 0).then_some(child);
    status::OK
}

/// The plugin a call from a callback counts for.
pub fn caller() -> PluginId {
    let host = host();
    host.speaks.or(host.running).unwrap_or(LAYER)
}

fn is_say(entity: Uuid, p: u32) -> bool {
    entity.to_u128() == 7 && [prop::PUSHED_ON_SERVER, prop::PUSHED_ON_CLIENT].contains(&p)
}

unsafe extern "C" fn get(ctx: Ctx, entity: Uuid, p: u32, out: OutParam<Value>) -> Status {
    if !is_say(entity, p) {
        // SAFETY: the caller's arguments.
        return unsafe { fake::f_entities::get(ctx, entity, p, out) };
    }
    let own = (caller(), p);
    let pushed = !host().unpushed.contains(&own);
    // SAFETY: plain data, for which zero is valid.
    let zero: Value = unsafe { core::mem::zeroed() };
    // SAFETY: the caller's place.
    unsafe {
        *out = Value {
            tag: value_tag::BOOL,
            i: i64::from(pushed),
            ..zero
        };
    }
    status::OK
}

unsafe extern "C" fn set(ctx: Ctx, entity: Uuid, p: u32, value: *const Value) -> Status {
    if !is_say(entity, p) {
        // SAFETY: the caller's arguments.
        return unsafe { fake::f_entities::set(ctx, entity, p, value) };
    }
    let own = (caller(), p);
    // SAFETY: the caller's value.
    let pushed = unsafe { (*value).i } != 0;
    let mut host = host();
    host.unpushed.retain(|say| *say != own);
    if !pushed {
        host.unpushed.push(own);
    }
    status::OK
}

pub static ENTITIES: Entities = Entities {
    get,
    set,
    data: kept::data,
    set_data: kept::set_data,
    remove_data: kept::remove_data,
    modifiers: kept::modifiers,
    add_modifier: kept::add_modifier,
    remove_modifier: kept::remove_modifier,
    ..fake::f_entities::TABLE
};
