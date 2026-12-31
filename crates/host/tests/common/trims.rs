//! Trim jobs and data pack checks of the tests' host: they wait in [`super::Host`] until the test
//! ends them.

use std::ffi::c_void;

use soulshale_abi::data::{
    Data, PackChange, PackCheckDone, PackCheckDoneFn, PackCheckSpec, PackProblem,
};
use soulshale_abi::trim::{
    Trim, TrimArea, TrimDone, TrimDoneFn, TrimJobSpec, TrimPlacesDone, TrimPlacesDoneFn,
    TrimPlacesSpec, trim_keep,
};
use soulshale_abi::{
    Bytes, Ctx, DropFn, Items, OutParam, PluginId, Status, Str, WorldHandle, status,
};

use super::{fake, host, text};

/// The world whose jobs the host takes; it knows no other.
pub const WORLD: u32 = 5;

/// A job that waits, with the address of its data.
#[derive(Clone, Copy)]
pub struct Job {
    done: TrimDoneFn,
    drop: Option<DropFn>,
    user: usize,
}

unsafe extern "C" fn begin_remove_chosen(
    plugin: PluginId,
    world: WorldHandle,
    run: Str,
    json: Bytes,
    chunks: Items<i64>,
    spec: *const TrimJobSpec,
) -> Status {
    if world.index != WORLD {
        // SAFETY: the caller's arguments.
        return unsafe {
            fake::f_trim::begin_remove_chosen(plugin, world, run, json, chunks, spec)
        };
    }
    // SAFETY: the caller's record.
    let spec = unsafe { *spec };
    host().jobs.push(Job {
        done: spec.done,
        drop: spec.drop,
        user: spec.user as usize,
    });
    status::OK
}

/// A list of places that waits, with the address of its data.
#[derive(Clone, Copy)]
pub struct Places {
    /// The rectangle asked for: `min_x`, `min_z`, `max_x`, `max_z`.
    pub rect: [i32; 4],
    done: TrimPlacesDoneFn,
    drop: Option<DropFn>,
    user: usize,
}

unsafe extern "C" fn begin_places(
    plugin: PluginId,
    world: WorldHandle,
    protect_radius: i32,
    spawn_radius: i32,
    spec: *const TrimPlacesSpec,
) -> Status {
    if world.index != WORLD {
        // SAFETY: the caller's arguments.
        return unsafe {
            fake::f_trim::begin_places(plugin, world, protect_radius, spawn_radius, spec)
        };
    }
    // SAFETY: the caller's record.
    let spec = unsafe { *spec };
    host().places.push(Places {
        rect: [spec.min_x, spec.min_z, spec.max_x, spec.max_z],
        done: spec.done,
        drop: spec.drop,
        user: spec.user as usize,
    });
    status::OK
}

/// Ends the oldest list of places with an area around each of `chunks`, as [`end_job`] does a job.
pub fn end_places(ctx: Ctx, chunks: &[(i32, i32)]) -> Status {
    let places = host().places.remove(0);
    let mut areas: Vec<TrimArea> = chunks
        .iter()
        .map(|&(x, z)| TrimArea {
            size: soulshale_abi::size_of::<TrimArea>(),
            x,
            z,
            radius: 4,
            keep: trim_keep::PROTECTED,
        })
        .collect();
    let end = TrimPlacesDone {
        size: soulshale_abi::size_of::<TrimPlacesDone>(),
        status: status::OK,
        message: Str::EMPTY,
        areas: Items::new(&areas),
        unread_players: 2,
    };
    let user = places.user as *mut c_void;
    // SAFETY: the list's own functions and data; the record lives for the call.
    let told = unsafe { (places.done)(user, ctx, &raw const end) };
    if let Some(drop) = places.drop {
        // SAFETY: as above; once.
        unsafe { drop(user) };
    }
    for area in &mut areas {
        area.x = 99;
    }
    told
}

pub static TRIM: Trim = Trim {
    begin_remove_chosen,
    begin_places,
    ..fake::f_trim::TABLE
};

/// Ends the oldest job with the trim `run`, as the server does: `done`, then `drop`. What `done` got
/// is gone when this returns.
pub fn end_job(ctx: Ctx, run: &str) -> Status {
    let job = host().jobs.remove(0);
    let mut run = run.to_owned();
    let mut results = vec![0_u32, 6];
    let end = TrimDone {
        size: soulshale_abi::size_of::<TrimDone>(),
        status: status::OK,
        message: Str::EMPTY,
        run: Str::new(&run),
        results: Items::new(&results),
        changed: 1,
        present: 0,
        damaged: 0,
        gone: 0,
    };
    let user = job.user as *mut c_void;
    // SAFETY: the job's own functions and data; the record lives for the call.
    let told = unsafe { (job.done)(user, ctx, &raw const end) };
    if let Some(drop) = job.drop {
        // SAFETY: as above; once.
        unsafe { drop(user) };
    }
    results.fill(99);
    // SAFETY: still text.
    unsafe { run.as_bytes_mut() }.fill(b'?');
    told
}

/// A check that waits, with the address of its data.
#[derive(Clone, Copy)]
pub struct Check {
    done: PackCheckDoneFn,
    drop: Option<DropFn>,
    user: usize,
}

/// Notes a change of the data packs.
fn note(change: *const PackChange) {
    // SAFETY: the caller's record.
    let change = unsafe { &*change };
    let (pack, beside) = (text(change.pack), text(change.beside));
    host()
        .packs
        .push((change.action, change.flags, pack, beside));
}

unsafe extern "C" fn reload_packs(
    plugin: PluginId,
    change: *const PackChange,
    out: OutParam<u64>,
) -> Status {
    note(change);
    // SAFETY: the caller's arguments.
    unsafe { fake::f_data::reload_packs(plugin, change, out) }
}

unsafe extern "C" fn begin_check_packs(
    plugin: PluginId,
    change: *const PackChange,
    spec: *const PackCheckSpec,
) -> Status {
    note(change);
    let mut host = host();
    let Some(checks) = host.checks.as_mut() else {
        drop(host);
        // SAFETY: the caller's arguments.
        return unsafe { fake::f_data::begin_check_packs(plugin, change, spec) };
    };
    // SAFETY: the caller's record.
    let spec = unsafe { *spec };
    checks.push(Check {
        done: spec.done,
        drop: spec.drop,
        user: spec.user as usize,
    });
    status::OK
}

pub static DATA: Data = Data {
    begin_check_packs,
    reload_packs,
    ..fake::f_data::TABLE
};

/// Ends the oldest check with problems at `ids`, as [`end_job`] does a job.
pub fn end_check(ctx: Ctx, ids: &[&str]) -> Status {
    let check = host().checks.as_mut().unwrap().remove(0);
    let mut problems: Vec<PackProblem> = ids
        .iter()
        .map(|id| PackProblem {
            size: soulshale_abi::size_of::<PackProblem>(),
            effect: 1,
            pack: Str::EMPTY,
            file: Str::EMPTY,
            registry: Str::EMPTY,
            id: Str::new(id),
            message: Str::EMPTY,
        })
        .collect();
    let end = PackCheckDone {
        size: soulshale_abi::size_of::<PackCheckDone>(),
        status: status::OK,
        message: Str::EMPTY,
        problems: Items::new(&problems),
    };
    let user = check.user as *mut c_void;
    // SAFETY: the check's own functions and data; the record lives for the call.
    let told = unsafe { (check.done)(user, ctx, &raw const end) };
    if let Some(drop) = check.drop {
        // SAFETY: as above; once.
        unsafe { drop(user) };
    }
    for problem in &mut problems {
        problem.id = Str::new("gone");
    }
    told
}
