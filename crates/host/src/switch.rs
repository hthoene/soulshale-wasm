//! Turning guests off for good and on again (`/soulshale plugins disable|enable`): the server
//! keeps the list of the plugins that are off and asks the layer through the service
//! `soulshale.child-manager`; a guest on the list gets no child ([`status::DENIED`]).
//! `/wasm disable` only pauses a guest until the next start.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use soulshale_abi::commands::Sender;
use soulshale_abi::hosting::child_state;
use soulshale_abi::{Ctx, Ptr, Status, Str, status};

use crate::command::{Reply, text};
use crate::guest::{Guest, Status as GuestStatus};
use crate::{Action, Layer, NotLoaded, native};

/// The service the server asks. Since version 2 the layer tells how a request ended and lists
/// its plugins; a server that knows version 1 only reads the first fields and sends them.
const SERVICE: &str = "soulshale.child-manager";
const VERSION: u32 = 2;

/// The operations of a [`Request`].
const ENABLE: u32 = 1;
const DISABLE: u32 = 2;

/// The table of [`SERVICE`].
#[repr(C)]
struct Table {
    size: u32,
    run: unsafe extern "C" fn(request: *const Request) -> Status,
    /// Hands a record per plugin to `push`: from any thread, also during a guest's call, so it
    /// answers from what is noted.
    plugins: unsafe extern "C" fn(state: *mut c_void, push: Push),
}

type Push = unsafe extern "C" fn(state: *mut c_void, plugin: *const Told);

/// A plugin of the layer ([`Table::plugins`]).
#[repr(C)]
struct Told {
    size: u32,
    /// One of [`state`].
    state: u32,
    id: Str,
    name: Str,
    version: Str,
    group: Str,
    reason: Str,
    file: Str,
}

/// `plugin_state` of `soulshale.lifecycle` 1.3.
mod state {
    pub const RUNNING: u32 = 0;
    pub const DISABLED: u32 = 1;
    pub const FAILED: u32 = 2;
    pub const STARTING: u32 = 4;
}

/// What the server asks; valid for the call.
#[repr(C)]
#[derive(Clone, Copy)]
struct Request {
    size: u32,
    op: u32,
    /// The guest's id.
    name: Str,
    sender: *const Sender,
    /// Since version 2: passed to `done`.
    ticket: u64,
    /// Since version 2: takes how it ended, from any thread, once.
    done: Done,
}

/// The size of a request of version 1.
const FIRST_REQUEST: usize = std::mem::offset_of!(Request, ticket);

type Done = unsafe extern "C" fn(ticket: u64, end: *const End);

/// How a request ended.
#[repr(C)]
struct End {
    size: u32,
    /// One of [`OFF`], [`ON`] and [`FAILED`].
    result: u32,
    /// Why it failed.
    text: Str,
}

const OFF: u32 = 0;
const ON: u32 = 1;
const FAILED: u32 = 2;

static TABLE: Table = Table {
    size: soulshale_abi::size_of::<Table>(),
    run,
    plugins,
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
    /// The requests that did not end yet, by guest.
    open: Mutex<Vec<(String, u64, Done)>>,
    /// The files no guest runs from, and why.
    idle: Mutex<BTreeMap<PathBuf, Idle>>,
}

/// A file that did not load.
#[derive(Clone)]
struct Idle {
    about: About,
    /// Turned off by an operator.
    off: bool,
    reason: String,
}

/// What a plugin's manifest says of it.
#[derive(Clone, Default)]
pub struct About {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its version.
    pub version: String,
}

/// `why` without what a plugin says itself about its failure: that is for the log, other plugins
/// can read this.
fn public(why: &str) -> String {
    for part in ["its load failed", "its enable failed"] {
        if why.starts_with(part) {
            return format!("{part}; the server log says more");
        }
    }
    why.to_owned()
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

    /// Notes how loading `path` went.
    pub fn loaded(&self, path: &Path, about: About, failed: Option<&NotLoaded>) {
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(failed) = failed else {
            idle.remove(path);
            return;
        };
        let (NotLoaded::Off(why) | NotLoaded::Failed(why)) = failed;
        let one = Idle {
            about,
            off: matches!(failed, NotLoaded::Off(_)),
            reason: public(why),
        };
        idle.insert(path.to_owned(), one);
    }

    /// Notes that the plugin of `path` was turned off.
    fn unloaded(&self, path: &Path, about: About) {
        let one = Idle {
            about,
            off: true,
            reason: String::new(),
        };
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        idle.insert(path.to_owned(), one);
    }

    /// Forgets the files that are gone.
    pub fn forget_gone(&self) {
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        idle.retain(|path, _| path.exists());
    }

    /// Tells the server that what it asked for the guest `id` ended: `failed` says why it did
    /// not work, else the guest runs or not as `on` says.
    pub fn end(&self, id: &str, on: bool, failed: Option<&str>) {
        let ended: Vec<_> = {
            let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
            open.extract_if(.., |(of, ..)| of == id).collect()
        };
        let text = failed.map(public).unwrap_or_default();
        let end = End {
            size: soulshale_abi::size_of::<End>(),
            result: match failed {
                Some(_) => FAILED,
                None if on => ON,
                None => OFF,
            },
            text: Str::new(&text),
        };
        for (_, ticket, done) in ended {
            // SAFETY: the server's function of the request; the record lives for the call.
            unsafe { done(ticket, &raw const end) };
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
    let Some(layer) = crate::layer().filter(|_| !request.is_null()) else {
        return status::INVALID_ARGUMENT;
    };
    // SAFETY: the server's request, valid during the call; its size comes first.
    let size = unsafe { request.cast::<u32>().read() } as usize;
    if size < FIRST_REQUEST {
        return status::INVALID_ARGUMENT;
    }
    // SAFETY: as above: the fields of version 1 are there.
    let (op, id, reply) = unsafe {
        let name = (&raw const (*request).name).read();
        let sender = (&raw const (*request).sender).read();
        let op = (&raw const (*request).op).read();
        (op, crate::rt::string(name), Reply::of(sender))
    };
    if !matches!(op, ENABLE | DISABLE) {
        return status::UNSUPPORTED;
    }
    if size >= size_of::<Request>() {
        // SAFETY: the whole record is there.
        let request = unsafe { *request };
        let open = &layer.switches.open;
        let mut open = open.lock().unwrap_or_else(PoisonError::into_inner);
        open.push((id.clone(), request.ticket, request.done));
    }
    match op {
        ENABLE => layer.defer(Action::TurnOn(id, reply)),
        _ => {
            // Noted now: the guest stays until its background tasks have ended.
            layer.switches.set_off(&id, true);
            layer.defer(Action::TurnOff(id, reply));
        }
    }
    status::OK
}

unsafe extern "C" fn plugins(user: *mut c_void, push: Push) {
    let Some(layer) = crate::layer() else {
        return;
    };
    let tell = |state: u32, about: &About, reason: &str, file: &Path| {
        let file = file.to_string_lossy();
        let told = Told {
            size: soulshale_abi::size_of::<Told>(),
            state,
            id: Str::new(&about.id),
            name: Str::new(&about.name),
            version: Str::new(&about.version),
            group: Str::new("WASM"),
            reason: Str::new(reason),
            file: Str::new(&file),
        };
        // SAFETY: the server's function and state; the record lives for the call.
        unsafe { push(user, &raw const told) };
    };
    let guests = crate::command::loaded(layer);
    for guest in &guests {
        let (state, reason) = match guest.status() {
            GuestStatus::Enabled => (state::RUNNING, ""),
            GuestStatus::Loading => (state::STARTING, ""),
            GuestStatus::Disabled => (state::DISABLED, "it is paused until the next start"),
            GuestStatus::Red => (state::FAILED, "it crashed; the server log says more"),
            GuestStatus::Removed => continue,
        };
        tell(state, &About::of(guest), reason, &guest.file);
    }
    let idle = &layer.switches.idle;
    let idle = idle.lock().unwrap_or_else(PoisonError::into_inner).clone();
    for (path, one) in idle {
        let state = if one.off {
            state::DISABLED
        } else {
            state::FAILED
        };
        tell(state, &one.about, &one.reason, &path);
    }
}

impl About {
    fn of(guest: &Guest) -> About {
        About {
            id: guest.id.clone(),
            name: guest.manifest.name.clone(),
            version: guest.manifest.version.clone(),
        }
    }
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
            self.switches.unloaded(&guest.file, About::of(&guest));
        }
        reply.send(&text::turned_off(id));
        self.switches.end(id, false, None);
    }

    /// Resumes a paused guest, else loads it from its file.
    pub(crate) fn turn_on(&self, id: String, ctx: Ctx, reply: Reply) {
        self.switches.set_off(&id, false);
        let reply = self.switches.asker(&id, reply);
        match self.guest(&id).map(|g| g.status()) {
            Some(GuestStatus::Enabled | GuestStatus::Disabled) => {
                self.pause(&id, false, reply);
                self.switches.end(&id, true, None);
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
