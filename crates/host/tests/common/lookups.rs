//! Profile lookups of the tests' host: they wait in [`super::Host`] until the test ends them.

use std::ffi::c_void;

use soulshale_abi::players::{ProfileLookupDone, ProfileLookupDoneFn, ProfileLookupSpec};
use soulshale_abi::{Ctx, DropFn, PluginId, Status, Str, Uuid, status};

use super::host;

/// A lookup that waits, with the address of its data.
#[derive(Clone, Copy)]
pub struct Lookup {
    done: ProfileLookupDoneFn,
    drop: Option<DropFn>,
    user: usize,
}

pub unsafe extern "C" fn begin_lookup_profile(
    _plugin: PluginId,
    _name: Str,
    _id: Uuid,
    _flags: u32,
    spec: *const ProfileLookupSpec,
) -> Status {
    // SAFETY: the caller's record.
    let spec = unsafe { *spec };
    host().lookups.push(Lookup {
        done: spec.done,
        drop: spec.drop,
        user: spec.user as usize,
    });
    status::OK
}

/// Ends the oldest lookup with `profile`, whose text is gone when this returns.
pub fn end_lookup(ctx: Ctx, profile: &str) -> Status {
    let lookup = host().lookups.remove(0);
    let mut profile = profile.to_owned();
    let end = ProfileLookupDone {
        size: soulshale_abi::size_of::<ProfileLookupDone>(),
        status: status::OK,
        message: Str::EMPTY,
        profile: Str::new(&profile),
    };
    let user = lookup.user as *mut c_void;
    // SAFETY: the lookup's own functions and data; the record lives for the call.
    let told = unsafe { (lookup.done)(user, ctx, &raw const end) };
    if let Some(drop) = lookup.drop {
        // SAFETY: as above; once.
        unsafe { drop(user) };
    }
    // SAFETY: ASCII stays UTF-8.
    unsafe { profile.as_bytes_mut() }.fill(b'?');
    told
}
