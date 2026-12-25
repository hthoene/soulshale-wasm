//! Turning guests off for good and on again (`/soulshale plugins disable|enable`): the server
//! keeps the list of the plugins that are off and asks the layer through the service
//! `soulshale.child-manager`; a guest on the list gets no child ([`status::DENIED`]).
//! `/wasm disable` only pauses a guest until the next start.

use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use soulshale_abi::commands::Sender;
use soulshale_abi::hosting::child_state;
use soulshale_abi::{Ctx, Ptr, Status, Str, status};

use crate::command::{Reply, text};
use crate::guest::Status as GuestStatus;
use crate::{Action, Layer, native};

/// The service the server asks, version 1.
const SERVICE: &str = "soulshale.child-manager";
const VERSION: u32 = 1;

/// The operations of a [`Request`].
const ENABLE: u32 = 1;
const DISABLE: u32 = 2;

/// The table of [`SERVICE`].
#[repr(C)]
struct Table {
    size: u32,
    run: unsafe extern "C" fn(request: *const Request) -> Status,
}

/// What the server asks; valid for the call.
#[repr(C)]
struct Request {
    size: u32,
    op: u32,
    /// The guest's id.
    name: Str,
    sender: *const Sender,
}

static TABLE: Table = Table {
    size: soulshale_abi::size_of::<Table>(),
    run,
};

/// How long the answer to `/wasm enable` of a guest that is off may take to come back through
/// the server.
const ASKED: Duration = Duration::from_secs(5);

/// The guests that are off, as far as the server told.
#[derive(Default)]
pub struct Switches {
    off: Mutex<BTreeSet<String>>,
    /// Who asked for a guest with `/wasm enable`, which goes through the console.
    asked: Mutex<Option<(String, Reply, Instant)>>,
}

impl Switches {
    /// Whether an operator turned the guest off for good; it may still be stopping.
    pub fn is_off(&self, id: &str) -> bool {
        self.off
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(id)
    }

    /// The guests that are off.
    pub fn all_off(&self) -> Vec<String> {
        let off = self.off.lock().unwrap_or_else(PoisonError::into_inner);
        off.iter().cloned().collect()
    }

    /// Notes whether the server lets the guest load.
    pub fn set_off(&self, id: &str, is: bool) {
        let mut off = self.off.lock().unwrap_or_else(PoisonError::into_inner);
        if is {
            off.insert(id.to_owned());
        } else {
            off.remove(id);
        }
    }

    /// Who gets the answer about `id` that the server wants sent to `reply`.
    fn asker(&self, id: &str, reply: Reply) -> Reply {
        let mut asked = self.asked.lock().unwrap_or_else(PoisonError::into_inner);
        match asked.take_if(|(asked, _, _)| asked == id) {
            Some((_, asker, at)) if at.elapsed() < ASKED && matches!(reply, Reply::Console) => {
                asker
            }
            _ => reply,
        }
    }
}

unsafe extern "C" fn run(request: *const Request) -> Status {
    // SAFETY: the server's request, valid during the call.
    let (Some(request), Some(layer)) = (unsafe { request.as_ref() }, crate::layer()) else {
        return status::INVALID_ARGUMENT;
    };
    if (request.size as usize) < size_of::<Request>() {
        return status::INVALID_ARGUMENT;
    }
    // SAFETY: as above.
    let (id, reply) = unsafe { (crate::rt::string(request.name), Reply::of(request.sender)) };
    match request.op {
        ENABLE => layer.defer(Action::TurnOn(id, reply)),
        DISABLE => {
            // Noted now: the guest stays until its background tasks have ended.
            layer.switches.set_off(&id, true);
            layer.defer(Action::TurnOff(id, reply));
        }
        _ => return status::UNSUPPORTED,
    }
    status::OK
}

impl Layer {
    /// Offers [`SERVICE`]; without it the server cannot turn guests off and on.
    pub(crate) fn offer_switches(&self) {
        let Some(lifecycle) = self.tables.lifecycle else {
            return;
        };
        let table: Ptr = core::ptr::from_ref(&TABLE).cast_mut().cast();
        // SAFETY: the host's table; the service's table is static.
        let s = unsafe { (lifecycle.provide_service)(self.id, Str::new(SERVICE), VERSION, table) };
        if s != status::OK {
            native::warn(&format!(
                "/soulshale plugins cannot turn WebAssembly plugins on and off (status {s})"
            ));
        }
    }

    /// Stops a guest and removes it; the server has it on its list already.
    pub(crate) fn turn_off(&self, id: &str, ctx: Ctx, reply: Reply) {
        self.switches.set_off(id, true);
        self.restarts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
        if let Some(guest) = self.guest(id) {
            self.stop(&guest, ctx, false);
            self.remove(&guest);
        }
        reply.send(&text::turned_off(id));
    }

    /// Resumes a paused guest, else loads it from its file.
    pub(crate) fn turn_on(&self, id: String, ctx: Ctx, reply: Reply) {
        self.switches.set_off(&id, false);
        let reply = self.switches.asker(&id, reply);
        match self.guest(&id).map(|g| g.status()) {
            Some(GuestStatus::Enabled | GuestStatus::Disabled) => {
                self.pause(&id, false, reply);
            }
            _ => self.run_action(Action::Reload(Some(id), reply), ctx),
        }
    }

    /// Pauses a guest or resumes it: the host skips its handlers, tasks and commands while it
    /// is disabled.
    pub(crate) fn pause(&self, id: &str, on: bool, reply: Reply) -> bool {
        let Some(g) = self.guest(id) else {
            reply.send(&text::unknown(id));
            return false;
        };
        match (g.status(), on) {
            (GuestStatus::Disabled, false) => {
                g.set_status(GuestStatus::Enabled);
                self.child_state(g.child(), child_state::ENABLED);
                g.deliver_soon();
            }
            (GuestStatus::Enabled, true) => {
                g.set_status(GuestStatus::Disabled);
                self.child_state(g.child(), child_state::DISABLED);
            }
            (s, _) => {
                reply.send(&text::already(id, s));
                return false;
            }
        }
        reply.send(&if on {
            text::paused(id)
        } else {
            text::resumed(id)
        });
        true
    }

    /// `/wasm enable` of a guest that is off for good: the server takes it off its list and
    /// asks the layer to start it.
    pub(crate) fn ask_to_turn_on(&self, id: &str, reply: Reply) -> bool {
        let line = format!("soulshale plugins enable wasm:{id}");
        *self
            .switches
            .asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((id.to_owned(), reply, Instant::now()));
        let s = self.tables.commands.map_or(status::UNSUPPORTED, |c| {
            // SAFETY: the host's table; the line lives during the call.
            unsafe { (c.run_console)(self.id, Str::new(&line)) }
        });
        if s != status::OK {
            reply.send(&text::failed(id, &format!("run /{line}")));
        }
        s == status::OK
    }
}
