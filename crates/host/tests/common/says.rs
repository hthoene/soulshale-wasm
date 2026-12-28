//! What each plugin says about pushing the player Alex, as the server keeps it: for the plugin whose
//! context the call has.

use soulshale_abi::entities::{Entities, prop};
use soulshale_abi::{Ctx, OutParam, PluginId, Status, Uuid, Value, status, value_tag};

use super::{LAYER, fake, host};

/// Contexts of threads: this and the plugin's number.
const THREADS: usize = 1 << 20;

pub unsafe extern "C" fn thread_ctx(plugin: PluginId, out: OutParam<Ctx>) -> Status {
    // SAFETY: the caller's place.
    unsafe { *out = (THREADS + plugin as usize) as Ctx };
    status::OK
}

/// The plugin a call with `ctx` counts for.
fn caller(ctx: Ctx) -> PluginId {
    match (ctx as usize).checked_sub(THREADS) {
        Some(plugin) => PluginId::try_from(plugin).unwrap(),
        None => host().running.unwrap_or(LAYER),
    }
}

fn is_say(entity: Uuid, p: u32) -> bool {
    entity.to_u128() == 7 && [prop::PUSHED_ON_SERVER, prop::PUSHED_ON_CLIENT].contains(&p)
}

unsafe extern "C" fn get(ctx: Ctx, entity: Uuid, p: u32, out: OutParam<Value>) -> Status {
    if !is_say(entity, p) {
        // SAFETY: the caller's arguments.
        return unsafe { fake::f_entities::get(ctx, entity, p, out) };
    }
    let own = (caller(ctx), p);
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
    let own = (caller(ctx), p);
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
    ..fake::f_entities::TABLE
};
