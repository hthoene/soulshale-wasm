//! `wasi:io/poll` under the deadlines. The epoch deadline stops a guest only while its own code
//! runs, so a guest that waits in the host (a sleep, a poll) waits no longer than to the hard
//! deadline of its entry. The other WASI calls the layer offers do not wait: standard input is
//! closed, the output goes to the log, and sockets reach no address.
//!
//! While a guest waits, no other callback of the instance runs. So a wait only for timers that end
//! after the deadline has no end the guest could see: it fails at once instead of keeping the
//! thread until then.

use std::collections::HashMap;
use std::future::Future;
use std::time::{Duration, Instant};

use wasmtime::component::{HasData, Linker, Resource, ResourceTable};
use wasmtime_wasi::clocks::WasiClocksView as _;
use wasmtime_wasi::p2::DynPollable;
use wasmtime_wasi::p2::bindings::clocks::monotonic_clock;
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
    timers: &'a mut Timers,
    id: &'a str,
}

/// When the timers among a guest's pollables end, by their number in its table.
pub type Timers = HashMap<u32, Instant>;

/// A timer's end that never comes: later than any deadline.
const NEVER: Duration = Duration::from_secs(1 << 32);

/// `wasi:clocks/monotonic-clock`, with a note of each timer.
pub struct Clock<'a>(&'a mut State);

struct HasClock;

impl HasData for HasClock {
    type Data<'a> = Clock<'a>;
}

impl Clock<'_> {
    fn timer(
        &mut self,
        ends: Duration,
        pollable: wasmtime::Result<Resource<DynPollable>>,
    ) -> wasmtime::Result<Resource<DynPollable>> {
        if let Ok(p) = &pollable
            && let Some(at) = Instant::now().checked_add(ends.min(NEVER))
        {
            self.0.timers.insert(p.rep(), at);
        }
        pollable
    }
}

impl monotonic_clock::Host for Clock<'_> {
    fn now(&mut self) -> wasmtime::Result<monotonic_clock::Instant> {
        monotonic_clock::Host::now(&mut self.0.clocks())
    }

    fn resolution(&mut self) -> wasmtime::Result<monotonic_clock::Duration> {
        monotonic_clock::Host::resolution(&mut self.0.clocks())
    }

    fn subscribe_instant(
        &mut self,
        when: monotonic_clock::Instant,
    ) -> wasmtime::Result<Resource<DynPollable>> {
        let mut clocks = self.0.clocks();
        let now = monotonic_clock::Host::now(&mut clocks)?;
        let made = monotonic_clock::Host::subscribe_instant(&mut clocks, when);
        self.timer(Duration::from_nanos(when.saturating_sub(now)), made)
    }

    fn subscribe_duration(
        &mut self,
        when: monotonic_clock::Duration,
    ) -> wasmtime::Result<Resource<DynPollable>> {
        let made = monotonic_clock::Host::subscribe_duration(&mut self.0.clocks(), when);
        self.timer(Duration::from_nanos(when), made)
    }
}

struct HasWaits;

impl HasData for HasWaits {
    type Data<'a> = Waits<'a>;
}

/// Replaces the linker's `wasi:io/poll` and `wasi:clocks/monotonic-clock`.
pub fn link(linker: &mut Linker<State>) -> wasmtime::Result<()> {
    linker.allow_shadowing(true);
    let r = poll::add_to_linker::<State, HasWaits>(linker, |s| {
        let left = s.deadline.left(crate::engine::epoch());
        Waits {
            left: Duration::from_millis(left * crate::engine::EPOCH_MS),
            table: &mut s.table,
            slept: &mut s.deadline.slept,
            timers: &mut s.timers,
            id: &s.id,
        }
    })
    .and_then(|()| monotonic_clock::add_to_linker::<State, HasClock>(linker, |s| Clock(s)));
    linker.allow_shadowing(false);
    r
}

impl Waits<'_> {
    /// Fails when all of `pollables` are timers that end after the deadline.
    fn may_end<'p>(
        &self,
        pollables: impl IntoIterator<Item = &'p Resource<DynPollable>>,
    ) -> wasmtime::Result<()> {
        let deadline = Instant::now() + self.left;
        let mut pollables = pollables.into_iter().peekable();
        let late =
            |p: &Resource<DynPollable>| self.timers.get(&p.rep()).is_some_and(|at| *at > deadline);
        if pollables.peek().is_some() && pollables.all(late) {
            return Err(waited_too_long(self.id));
        }
        Ok(())
    }
}

/// The error of a guest that waits for longer than its call may take.
fn waited_too_long(id: &str) -> wasmtime::Error {
    wasmtime::Error::msg(format!(
        "{id} ran longer than its hard deadline: it waits for longer than this call may take. While \
         it waits, none of its other callbacks runs, so it can never wait for its own task, event \
         or answer; do the rest of the work in that callback instead"
    ))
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
    r.unwrap_or_else(|_| Err(waited_too_long(id)))
}

impl poll::Host for Waits<'_> {
    fn poll(&mut self, pollables: Vec<Resource<DynPollable>>) -> wasmtime::Result<Vec<u32>> {
        self.may_end(&pollables)?;
        let f = unbounded::Host::poll(self.table, pollables);
        bounded(self.left, self.slept, self.id, f)
    }
}

impl poll::HostPollable for Waits<'_> {
    fn ready(&mut self, pollable: Resource<DynPollable>) -> wasmtime::Result<bool> {
        poll::HostPollable::ready(self.table, pollable)
    }

    fn block(&mut self, pollable: Resource<DynPollable>) -> wasmtime::Result<()> {
        self.may_end([&pollable])?;
        let f = unbounded::HostPollable::block(self.table, pollable);
        bounded(self.left, self.slept, self.id, f)
    }

    fn drop(&mut self, pollable: Resource<DynPollable>) -> wasmtime::Result<()> {
        self.timers.remove(&pollable.rep());
        poll::HostPollable::drop(self.table, pollable)
    }
}
