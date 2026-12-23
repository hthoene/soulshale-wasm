//! Callbacks of registrations the host never drops: commands with their suggestions, and chat
//! renderers. The host may still call one it copied before the guest was removed, so it gets a
//! number instead of an address: once the guest stopped, the number finds nothing, and nothing of
//! the guest stays.

use core::ffi::c_void;
use std::collections::HashMap;
use std::ops::Deref;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use soulshale_abi::status;

use crate::guest::{Bound, Guest};
use crate::quota;
use crate::rt::{Callback, Fail};

/// The callbacks of all guests by their numbers, which are odd (the address of a [`Callback`]
/// never is) and never used again.
#[derive(Default)]
pub struct Registry {
    callbacks: RwLock<HashMap<usize, Arc<Callback>>>,
    made: AtomicUsize,
}

impl Registry {
    fn add(&self, callback: Callback) -> usize {
        let number = self.made.fetch_add(1, Ordering::Relaxed) * 2 + 1;
        self.callbacks
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(number, Arc::new(callback));
        number
    }

    fn get(&self, number: usize) -> Option<Arc<Callback>> {
        let callbacks = self
            .callbacks
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        callbacks.get(&number).cloned()
    }

    fn remove(&self, numbers: impl Iterator<Item = usize>) {
        let removed: Vec<_> = {
            let mut callbacks = self
                .callbacks
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            numbers.filter_map(|n| callbacks.remove(&n)).collect()
        };
        // The last one may drop its guest: not under the lock.
        drop(removed);
    }
}

/// A callback found by the user data the host passes back.
pub enum Found<'a> {
    /// One the host drops.
    Own(&'a Callback),
    /// One of the [`Registry`]; it lives until the call ends.
    Shared(Arc<Callback>),
}

impl Deref for Found<'_> {
    type Target = Callback;
    fn deref(&self) -> &Callback {
        match self {
            Found::Own(callback) => callback,
            Found::Shared(callback) => callback,
        }
    }
}

/// The callback of `user`; none when its guest stopped.
///
/// # Safety
/// `user` is the user data of a registration the glue made; one with a `drop` is not dropped yet.
pub unsafe fn find<'a>(user: *mut c_void) -> Option<Found<'a>> {
    if user.addr() % 2 == 1 {
        return crate::layer()?
            .callbacks
            .get(user.addr())
            .map(Found::Shared);
    }
    // SAFETY: the caller's contract; an even value is the address of a `Callback`.
    unsafe { user.cast::<Callback>().as_ref() }.map(Found::Own)
}

/// What makes two callbacks the same: the functions, the user data and the instance.
type Key = (Vec<u32>, u64, Bound);

/// The numbers of a guest's callbacks.
#[derive(Default)]
pub struct Numbers {
    /// Of chat renderers.
    kept: HashMap<Key, usize>,
    /// Of commands.
    lasting: HashMap<Key, usize>,
    /// The guest stopped: it registers nothing any more.
    closed: bool,
}

/// Which callbacks are counted together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Chat renderers, at most [`quota::MAX_KEPT`].
    Kept,
    /// Commands: they count as the guest's other callbacks.
    Lasting,
}

impl Guest {
    /// The user data of the callback of `fns`, `user` and `bound`, made on first use: setting the
    /// same renderer or command again does not grow.
    pub fn shared_callback(
        self: &Arc<Self>,
        kind: Kind,
        fns: &[u32],
        user: u64,
        bound: Bound,
    ) -> Result<*mut c_void, Fail> {
        let layer = crate::layer().ok_or_else(|| Fail::new(status::DISABLED, "no layer"))?;
        let mut numbers = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        if numbers.closed {
            return Err(Fail::new(status::DISABLED, "the plugin is being removed"));
        }
        let list = match kind {
            Kind::Kept => &mut numbers.kept,
            Kind::Lasting => &mut numbers.lasting,
        };
        let key = (fns.to_vec(), user, bound);
        if let Some(number) = list.get(&key) {
            return Ok(core::ptr::without_provenance_mut(*number));
        }
        if kind == Kind::Kept && list.len() >= quota::MAX_KEPT {
            return Err(quota::limit(format!(
                "this plugin set {} different chat renderers, its limit",
                quota::MAX_KEPT
            )));
        }
        let callback = Callback::new(Arc::clone(self), fns, user, None, bound)?;
        let number = layer.callbacks.add(callback);
        list.insert(key, number);
        Ok(core::ptr::without_provenance_mut(number))
    }

    /// Ends its commands and chat renderers, which keep the guest alive; a call that runs keeps
    /// it until it ends.
    pub fn end_shared(&self) {
        let (kept, lasting) = {
            let mut numbers = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            numbers.closed = true;
            (
                std::mem::take(&mut numbers.kept),
                std::mem::take(&mut numbers.lasting),
            )
        };
        if let Some(layer) = crate::layer() {
            let numbers = kept.into_values().chain(lasting.into_values());
            layer.callbacks.remove(numbers);
        }
    }
}
