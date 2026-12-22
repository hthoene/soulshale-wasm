//! `wasi:io/poll` under the deadlines. The epoch deadline stops a guest only while its own code
//! runs, so a guest that waits in the host (a sleep, a poll) waits no longer than to the hard
//! deadline of its entry. The other WASI calls the layer offers do not wait: standard input is
//! closed, the output goes to the log, and sockets reach no address.

use std::future::Future;
use std::time::{Duration, Instant};

use wasmtime::component::{HasData, Linker, Resource, ResourceTable};
use wasmtime_wasi::p2::DynPollable;
use wasmtime_wasi::p2::bindings::io::poll as unbounded;
use wasmtime_wasi::p2::bindings::sync::io::poll;
use wasmtime_wasi::runtime::in_tokio;

use crate::state::State;

/// The pollables of a guest and the longest its entry may still wait.
pub struct Waits<'a> {
    table: &'a mut ResourceTable,
    left: Duration,
    /// The milliseconds the guest waited in its entry.
    slept: &'a mut u64,
    id: &'a str,
}

struct HasWaits;

impl HasData for HasWaits {
    type Data<'a> = Waits<'a>;
}

/// Replaces the linker's `wasi:io/poll`.
pub fn link(linker: &mut Linker<State>) -> wasmtime::Result<()> {
    linker.allow_shadowing(true);
    let r = poll::add_to_linker::<State, HasWaits>(linker, |s| {
        let left = s.deadline.left(crate::engine::epoch());
        Waits {
            left: Duration::from_millis(left * crate::engine::EPOCH_MS),
            table: &mut s.table,
            slept: &mut s.deadline.slept,
            id: &s.id,
        }
    });
    linker.allow_shadowing(false);
    r
}

/// Waits for `f`, or traps at the deadline.
fn bounded<R>(
    left: Duration,
    slept: &mut u64,
    id: &str,
    f: impl Future<Output = wasmtime::Result<R>>,
) -> wasmtime::Result<R> {
    let start = Instant::now();
    let r = in_tokio(async { tokio::time::timeout(left, f).await });
    *slept += u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX / 2);
    r.unwrap_or_else(|_| Err(crate::guest::past_deadline(id)))
}

impl poll::Host for Waits<'_> {
    fn poll(&mut self, pollables: Vec<Resource<DynPollable>>) -> wasmtime::Result<Vec<u32>> {
        let f = unbounded::Host::poll(self.table, pollables);
        bounded(self.left, self.slept, self.id, f)
    }
}

impl poll::HostPollable for Waits<'_> {
    fn ready(&mut self, pollable: Resource<DynPollable>) -> wasmtime::Result<bool> {
        poll::HostPollable::ready(self.table, pollable)
    }

    fn block(&mut self, pollable: Resource<DynPollable>) -> wasmtime::Result<()> {
        let f = unbounded::HostPollable::block(self.table, pollable);
        bounded(self.left, self.slept, self.id, f)
    }

    fn drop(&mut self, pollable: Resource<DynPollable>) -> wasmtime::Result<()> {
        poll::HostPollable::drop(self.table, pollable)
    }
}
