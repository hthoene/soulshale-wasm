//! `soulshale-wasm`: the WebAssembly plugin layer of Soulshale.
//!
//! A native plugin (id `wasm`) that runs plugins built as WebAssembly components, each in a
//! sandbox of its own: it can call only the functions of the plugin ABI it was granted, it
//! reaches only its own folder and those the operator lets it read, a runaway loop or a crash stops only it, and the server keeps
//! running. Each guest is a child plugin of the layer (`soulshale.hosting` 2.1), so the host
//! attributes its time, registrations and crashes to it as to a native plugin.
//!
//! The folder `plugins/wasm/` holds the guests (`*.wasm`), the operator's
//! `permissions.toml`, the compiled code (`.cache/`) and each guest's own folder.

#![allow(
    unsafe_code,
    reason = "the layer is a native plugin: it implements and calls the plugin ABI, a C ABI"
)]

use std::collections::BTreeMap;
use std::io::Read as _;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock, Weak};
use std::time::{Duration, Instant};

use soulshale_abi::events::Events;
use soulshale_abi::hosting::{ChildPlugin, ChildRights, Hosting, child_flag, child_state};
use soulshale_abi::lifecycle::Lifecycle;
use soulshale_abi::scheduler::{Scheduler, TaskFn, TaskSpec};
use soulshale_abi::{
    ABI_MAJOR, ABI_MINOR, Bytes, Ctx, DropFn, HostRoot, Items, Owner, PluginId, PluginInfo, Status,
    Str, owner, panic_strategy, plugin_flag, status,
};
use wasmtime::component::Linker;

mod backlog;
mod cache;
mod clean;
mod command;
mod domain;
mod engine;
mod enter;
mod files;
mod folder;
mod freed;
mod function;
mod guard;
mod guest;
mod handles;
mod joins;
mod last_save;
mod logpipe;
mod native;
mod others;
mod patience;
mod perms;
mod quota;
mod rt;
mod scan;
mod server_wait;
mod shared;
mod state;
mod stored;
mod switch;
mod wait;

/// The generated glue between the guests' imports and exports and the native tables.
#[allow(
    clippy::all,
    clippy::pedantic,
    unused_parens,
    unused_imports,
    unreachable_code,
    missing_docs,
    reason = "generated from the ABI's definition"
)]
mod glue {
    use crate::enter::Order;
    use crate::patience::Late;
    use crate::rt::{self, Convert, Cx, Entry, Fail};
    use crate::state::State;
    use crate::{backlog, command, function, guard, stored};
    use wasmtime::component::{
        ComponentType, Instance, Lift, Linker, LinkerInstance, Lower, TypedFunc,
    };
    use wasmtime::{Store, StoreContextMut};

    include!(concat!(env!("OUT_DIR"), "/glue.rs"));
}

use domain::{Domains, Hold, OwnerKey};
use guest::{Guest, Status as GuestStatus};

/// Something the layer does in the next global phase, outside of any guest call.
#[derive(Debug)]
pub enum Action {
    /// Removes a crashed guest's instances and child (it stays listed as crashed).
    Teardown(String),
    /// Loads a guest again from its file (or for the first time); `None`: every guest and
    /// every new file.
    Reload(Option<String>, command::Reply),
    /// Loads a file.
    Load(PathBuf, command::Reply),
    /// Starts a crashed guest again.
    Restart(Weak<Guest>),
    /// Stops a guest an operator turned off for good.
    TurnOff(String, command::Reply),
    /// Starts one that was off, paused or crashed.
    TurnOn(String, command::Reply),
}

/// Why a file did not load.
pub(crate) enum NotLoaded {
    /// An operator turned the plugin off; the text says how to turn it on.
    Off(String),
    Failed(String),
}

impl From<String> for NotLoaded {
    fn from(why: String) -> NotLoaded {
        NotLoaded::Failed(why)
    }
}

/// When a file changed last, and its size.
type Stamp = (Option<std::time::SystemTime>, u64);

/// How long after its first, second and third crash a guest starts again, in seconds; after
/// the next one it stays off.
const RESTARTS: [u64; 3] = [10, 60, 300];
/// How many ticks pass until the layer looks again whether a guest's background task ended.
const TASKS_END: u64 = 5;
/// How long a guest runs until its crashes are forgotten.
const FORGIVEN: Duration = Duration::from_secs(1800);

/// The layer.
pub struct Layer {
    /// The host's root table.
    pub root: &'static HostRoot,
    /// The layer's plugin id.
    pub id: PluginId,
    /// The native tables of the interfaces guests reach.
    pub tables: glue::Tables,
    hosting: &'static Hosting,
    /// `soulshale.hosting` with the waits for a held domain; none on a server before 1.4.
    pub(crate) locks: Option<&'static Hosting>,
    /// `soulshale.hosting` with the rights of children; none on a server before 1.5.
    rights: Option<&'static Hosting>,
    /// The server knows rights for a single API; not before `soulshale.hosting` 1.6.
    api_rights: bool,
    /// `soulshale.hosting` with the join gates; none on a server before 1.8.
    pub(crate) gates: Option<&'static Hosting>,
    /// The server takes a child's wish for values per world; not before `soulshale.hosting` 1.7.
    asks_for_values: bool,
    /// `soulshale.hosting` with calls in the name of a child; none on a server before 1.9.
    speaks: Option<&'static Hosting>,
    scheduler: &'static Scheduler,
    /// `plugins/wasm/`.
    pub dir: PathBuf,
    /// The domains guest calls run under.
    pub domains: Domains,
    /// The guests, in load order.
    pub guests: RwLock<Vec<Arc<Guest>>>,
    /// The guests' commands and chat renderers.
    pub(crate) callbacks: shared::Registry,
    /// What guests do after the last save of a stop.
    pub(crate) last_saves: last_save::LastSaves,
    /// The operator's grants and limits.
    pub perms: Mutex<perms::Perms>,
    /// The files of the plugin ids.
    pub files: Mutex<files::Files>,
    /// The ids of the plugin files, by path, while the file stays the same.
    ids: Mutex<BTreeMap<PathBuf, (Stamp, String)>>,
    /// How often guests started again after a crash, and when they crashed last.
    restarts: Mutex<BTreeMap<String, (usize, Instant)>>,
    /// The guests that are off for good.
    pub(crate) switches: switch::Switches,
    actions: Mutex<Vec<Action>>,
    queued: AtomicBool,
    enabled: AtomicBool,
}

static LAYER: OnceLock<Layer> = OnceLock::new();

/// The layer, once loaded.
pub fn layer() -> Option<&'static Layer> {
    LAYER.get()
}

/// `child_state::CRASHED` of `soulshale.hosting` 1.3: a crashed guest is not running for the
/// server (`plugins.required`), also while its events stay cancelled. An older server refuses the
/// state and goes on as before.
pub(crate) const CHILD_CRASHED: u32 = 3;

/// Bits of a guest's flags its child keeps.
const CHILD_FLAGS: u32 = plugin_flag::REGION_SAFE;

impl Layer {
    /// What an outermost entry with `ctx` holds: its owner's domain (or all of them), none
    /// outside the ticks.
    pub(crate) fn hold_of(&self, ctx: Ctx) -> Hold {
        // A server that cannot wait for a domain knows no way out when two threads wait for each
        // other: there one lock keeps them apart, for the tasks as well.
        let apart = if self.locks.is_some() {
            Hold::Apart
        } else {
            Hold::Owner(OwnerKey::Global)
        };
        let Some(o) = self.owner_of(ctx) else {
            return apart;
        };
        match o.kind {
            owner::WORLD | owner::REGION | owner::ENTITY => {
                Hold::Owner(OwnerKey::World(o.world.index))
            }
            owner::EXCLUSIVE => Hold::Exclusive,
            owner::BACKGROUND => apart,
            _ => Hold::Owner(OwnerKey::Global),
        }
    }

    /// What an entry with `ctx` holds on this thread: inside a guest call, what that holds.
    pub(crate) fn hold_now(&self, ctx: Ctx) -> Hold {
        domain::current().unwrap_or_else(|| self.hold_of(ctx))
    }

    /// Counts the time a tick waited for the guest with a child id.
    pub(crate) fn kept_waiting(&self, child: PluginId, spent: u64, now: u64) {
        let guests = self.guests.read().unwrap_or_else(PoisonError::into_inner);
        let guest = guests.iter().find(|g| g.child() == child).cloned();
        drop(guests);
        if let Some(guest) = guest {
            guest.kept_waiting(spent, now);
        }
    }

    /// Whether `ctx` is of a thread that runs the server's ticks (it owns something).
    pub(crate) fn owns(&self, ctx: Ctx) -> bool {
        self.owner_of(ctx)
            .is_some_and(|o| o.kind != owner::BACKGROUND)
    }

    /// The owner of `ctx`; none without a context.
    pub(crate) fn owner_of(&self, ctx: Ctx) -> Option<Owner> {
        if ctx.is_null() {
            return None;
        }
        let mut out = core::mem::MaybeUninit::<Owner>::uninit();
        // SAFETY: the host's table; `ctx` is the context the host passed to the callback.
        if unsafe { (self.scheduler.current)(ctx, out.as_mut_ptr()) } != status::OK {
            return None;
        }
        // SAFETY: written by the host on OK.
        Some(unsafe { out.assume_init() })
    }

    /// Lets the calls through `ctx`, the context of a running callback of the layer, count for a
    /// child; 0: for the layer again.
    pub(crate) fn speak_for(&self, ctx: Ctx, child: PluginId) {
        if let Some(hosting) = self.speaks {
            // SAFETY: the host's table. It refuses only a child that is gone.
            let _ = unsafe { (hosting.speak_for)(ctx, child) };
        }
    }

    /// Changes a child's state.
    pub fn child_state(&self, child: PluginId, state: u32) {
        if child != 0 {
            // SAFETY: the host's table.
            let _ = unsafe { (self.hosting.set_child_state)(self.id, child, state) };
        }
    }

    /// Releases a handle a guest still held (an item stack is logged as SNBT first).
    pub fn release(&self, guest: &Guest, kind: usize, host: u64) {
        let child = guest.child();
        if kind == 0
            && let Some(items) = self.tables.items
        {
            // SAFETY: the host's table; the buffer lives during the call.
            let snbt = native::read_string(|b| unsafe { (items.to_snbt)(child, host, b) });
            if let Ok(snbt) = snbt {
                native::warn(&format!(
                    "{}: dropped an item stack it held: {snbt}",
                    guest.id
                ));
            }
        }
        let name = glue::HANDLE_KINDS.get(kind).copied().unwrap_or("handle");
        if glue::release(&self.tables, child, kind, host) != status::OK {
            native::warn(&format!("{}: could not release a {name} it held", guest.id));
        }
    }

    /// Does `action` in the next global phase.
    pub fn defer(&self, action: Action) {
        self.defer_for(0, action);
    }

    /// Does `action` in a global phase after `ticks`.
    fn defer_for(&self, ticks: u64, action: Action) {
        self.actions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(action);
        if self.queued.swap(true, Ordering::AcqRel) {
            return;
        }
        // With every world, as at the start and the stop: they start and stop guests.
        let (kind, user) = (owner::EXCLUSIVE, core::ptr::null_mut());
        if !self.schedule(kind, ticks, run_actions, user, None) {
            self.queued.store(false, Ordering::Release);
            native::error("could not schedule the layer's work; it runs with the next command");
        }
    }

    /// Runs `run` between two ticks after `delay_ticks`, on the global owner or with every world
    /// (`kind`, one of [`owner`]); false when the server refused.
    fn schedule(
        &self,
        kind: u32,
        delay_ticks: u64,
        run: TaskFn,
        user: *mut core::ffi::c_void,
        drop: Option<DropFn>,
    ) -> bool {
        let spec = TaskSpec {
            size: soulshale_abi::size_of::<TaskSpec>(),
            owner: Owner {
                kind,
                world: soulshale_abi::WorldHandle::NONE,
                pos: soulshale_abi::BlockPos { x: 0, y: 0, z: 0 },
                entity: soulshale_abi::Uuid::from_u128(0),
            },
            delay_ticks,
            period_ticks: 0,
            run,
            drop,
            user,
            retired: None,
            flags: 0,
        };
        self.schedule_for(self.id, &spec)
    }

    /// Schedules a task of `plugin`; false when the server refused.
    pub(crate) fn schedule_for(&self, plugin: PluginId, spec: &TaskSpec) -> bool {
        let mut id = 0u64;
        // SAFETY: the host's table; the record lives during the call.
        let s = unsafe { (self.scheduler.schedule)(plugin, spec, &raw mut id) };
        s == status::OK
    }

    /// A guest by id.
    pub fn guest(&self, id: &str) -> Option<Arc<Guest>> {
        self.guests
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|g| g.id == id)
            .cloned()
    }

    /// The guest files of the folder, by their name without the extension.
    pub fn present(&self) -> BTreeMap<String, PathBuf> {
        let mut out = BTreeMap::new();
        let Ok(dir) = std::fs::read_dir(&self.dir) else {
            return out;
        };
        for entry in dir.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "wasm")
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            {
                out.insert(stem.to_owned(), path);
            }
        }
        out
    }

    /// The guest files of the folder with the id each loads as: the one of its manifest, else
    /// its name.
    fn files(&self) -> Vec<(String, PathBuf)> {
        let present = self.present();
        let mut ids = self.ids.lock().unwrap_or_else(PoisonError::into_inner);
        ids.retain(|path, _| present.values().any(|p| p == path));
        let with_id = present.into_iter().map(|(stem, path)| {
            let meta = std::fs::metadata(&path).ok();
            let stamp = meta.map_or((None, 0), |m| (m.modified().ok(), m.len()));
            if let Some((_, id)) = ids.get(&path).filter(|(at, _)| *at == stamp) {
                return (id.clone(), path);
            }
            let bytes = self.read_file(&path);
            let component = bytes.and_then(|b| soulshale_wasm_manifest::read(&b));
            let manifest = component.ok().and_then(|c| c.manifest?.ok());
            let id = manifest.map_or(stem, |m| m.id);
            ids.insert(path.clone(), (stamp, id.clone()));
            (id, path)
        });
        with_id.collect()
    }

    /// The file of an id among `files`: the one its plugin runs from, else the one the id
    /// belongs to, else the first with it.
    fn file_of<'a>(&self, id: &str, files: &'a [(String, PathBuf)]) -> Option<&'a PathBuf> {
        let running = self.guest(id).map(|g| g.file.clone());
        let paths = || files.iter().map(|(_, path)| path);
        if let Some(path) = paths().find(|p| running.as_ref() == Some(*p)) {
            return Some(path);
        }
        let known = self.files.lock().unwrap_or_else(PoisonError::into_inner);
        let owner = known.file_of(id);
        drop(known);
        let same = || files.iter().filter(|f| f.0 == id).map(|(_, path)| path);
        let owns = |path: &&PathBuf| Some(files::stem(path)) == owner;
        same().find(owns).or_else(|| same().next())
    }

    /// The id and file of the plugin an operator means with `name`: its id, or else the name of
    /// its file.
    pub fn find(&self, name: &str) -> Option<(String, PathBuf)> {
        let files = self.files();
        if let Some(path) = self.file_of(name, &files) {
            return Some((name.to_owned(), path.clone()));
        }
        // The file of this plugin is gone.
        if self.guest(name).is_some() {
            return None;
        }
        files.into_iter().find(|f| files::stem(&f.1) == name)
    }

    /// The files no guest runs from, each with the name [`Self::find`] finds it by.
    pub fn not_loaded(&self) -> Vec<(String, PathBuf)> {
        let files = self.files();
        let running: Vec<PathBuf> = {
            let guests = self.guests.read().unwrap_or_else(PoisonError::into_inner);
            guests.iter().map(|g| g.file.clone()).collect()
        };
        let others = files.iter().filter(|(_, path)| !running.contains(path));
        let named = others.map(|(id, path)| {
            let first = self.file_of(id, &files) == Some(path);
            let name = if first { id.clone() } else { files::stem(path) };
            (name, path.clone())
        });
        named.collect()
    }

    /// The content of a guest file, unless it is too large.
    pub(crate) fn read_file(&self, path: &Path) -> Result<Vec<u8>, String> {
        let max = {
            let perms = self.perms.lock().unwrap_or_else(PoisonError::into_inner);
            perms.max_file()
        };
        let mut file = std::fs::File::open(path).map_err(|e| format!("{e}"))?;
        let mut bytes = Vec::new();
        std::io::Read::take(&mut file, max.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|e| format!("{e}"))?;
        if bytes.len() as u64 > max {
            return Err(format!(
                "it is larger than {} MiB (`max-file` in permissions.toml allows more)",
                max >> 20
            ));
        }
        Ok(bytes)
    }

    /// Checks that a file may use its id, with what the id has already.
    fn claim(&self, id: &str, path: &Path, sha256: &str, ask: bool) -> Result<(), String> {
        let listed = {
            let perms = self.perms.lock().unwrap_or_else(PoisonError::into_inner);
            perms.listed(id)
        };
        let folder = self.dir.join(id);
        let filled = std::fs::read_dir(&folder).is_ok_and(|mut d| d.next().is_some());
        let mut others: Vec<String> = self.present().into_keys().collect();
        let stem = files::stem(path);
        others.retain(|o| *o != stem);
        let mut files = self.files.lock().unwrap_or_else(PoisonError::into_inner);
        files
            .claim(&files::Claim {
                id,
                path,
                sha256,
                owns: filled || !listed.is_empty(),
                others: &others,
                ask,
            })
            .map_err(|why| {
                let mut gets = match listed.as_slice() {
                    [] => String::new(),
                    list => format!("the capabilities {} and ", list.join(", ")),
                };
                gets.push_str(&format!("the folder {}", folder.display()));
                format!("{why} {gets}. If that is right, run `/wasm approve {stem}`")
            })
    }

    /// Lets a file that never ran have its id before the id gets its first grant: after that
    /// the id would count as another file's. A refusal comes when the file loads.
    pub fn claim_new(&self, id: &str, path: &Path) {
        if self.guest(id).is_none()
            && let Ok(bytes) = self.read_file(path)
        {
            let perms = self.perms.lock().unwrap_or_else(PoisonError::into_inner);
            let ask = perms.ask_on_update();
            drop(perms);
            let _ = self.claim(id, path, &sha256_hex(&bytes), ask);
        }
    }

    /// [`Self::load_guest`], noted for the server's list of plugins.
    fn load_file(
        &self,
        path: &Path,
        state: Option<Vec<u8>>,
        ctx: Ctx,
    ) -> Result<Arc<Guest>, NotLoaded> {
        let mut about = switch::About {
            id: files::stem(path),
            name: files::stem(path),
            version: String::new(),
        };
        let result = self.load_guest(path, state, ctx, &mut about);
        self.switches.loaded(path, about, result.as_ref().err());
        result
    }

    /// Loads a guest file: checks its manifest and grants, compiles it, makes its child and
    /// instance, and runs its `load` (and `enable` once the layer runs).
    fn load_guest(
        &self,
        path: &Path,
        state: Option<Vec<u8>>,
        ctx: Ctx,
        about: &mut switch::About,
    ) -> Result<Arc<Guest>, NotLoaded> {
        let bytes = self.read_file(path)?;
        let component = soulshale_wasm_manifest::read(&bytes)?;
        let imported = soulshale_wasm_manifest::api(&component.imports);
        let manifest = match component.manifest {
            Some(m) => tidy(m.map_err(|e| format!("its manifest: {e}"))?),
            None => {
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default();
                native::warn(&format!(
                    "{}: not packed with `soulshale-wasm pack`; it gets its safe capabilities",
                    path.display()
                ));
                soulshale_wasm_manifest::Manifest {
                    id: stem.to_owned(),
                    name: stem.to_owned(),
                    permissions: soulshale_wasm_manifest::safe_capabilities(&imported),
                    api: imported.clone(),
                    ..Default::default()
                }
            }
        };
        soulshale_wasm_manifest::check_id(&manifest.id)?;
        *about = switch::About {
            id: manifest.id.clone(),
            name: manifest.name.clone(),
            version: manifest.version.clone(),
        };
        if let Some(i) = imported.keys().find(|i| !manifest.api.contains_key(*i)) {
            return Err(format!(
                "it imports {i}, which its manifest does not declare (pack it again)"
            )
            .into());
        }
        let lacking = self.tables.lacking();
        if let Some((i, minor)) = lacking.iter().find(|(i, _)| imported.contains_key(*i)) {
            return Err(format!(
                "it needs {i} 2.{minor} or newer, which this server lacks (update the server)"
            )
            .into());
        }
        if self.guest(&manifest.id).is_some() {
            return Err(format!("the id `{}` is loaded already", manifest.id).into());
        }
        let closed = guard::closed(&manifest.cancel_on_crash)?;
        let kept = guard::kept_kinds(&manifest.late_events)?;
        let sha256 = sha256_hex(&bytes);
        let ask = {
            let perms = self.perms.lock().unwrap_or_else(PoisonError::into_inner);
            perms.ask_on_update()
        };
        self.claim(&manifest.id, path, &sha256, ask)?;
        if crashes::skip(&self.dir, &manifest.id) {
            return Err("it crashed while starting at the last two starts; skipped once (it loads again at the next start or `/wasm reload`)".to_owned().into());
        }
        let (granted, (limits, notes)) = {
            let perms = self.perms.lock().unwrap_or_else(PoisonError::into_inner);
            (perms.decide(&manifest)?, perms.limits(&manifest))
        };
        for note in notes {
            native::warn(&note);
        }
        let unknown: Vec<String> = manifest
            .optional_permissions
            .keys()
            .filter(|c| !soulshale_wasm_manifest::known(c))
            .map(|c| format!("`{c}`"))
            .collect();
        if !unknown.is_empty() {
            native::warn(&format!(
                "{}: it runs without {}, which this layer does not know (built for a newer layer?)",
                manifest.id,
                unknown.join(", ")
            ));
        }
        let compiled = engine::compile(&bytes, &self.dir.join(".cache"))?;
        let engine = engine::engine()?;
        let mut linker = Linker::new(engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker).map_err(|e| format!("{e:#}"))?;
        wait::link(&mut linker).map_err(|e| format!("{e:#}"))?;
        folder::link(&mut linker).map_err(|e| format!("{e:#}"))?;
        others::link(&mut linker).map_err(|e| format!("{e:#}"))?;
        let allow = |i: &str, f: &str| {
            soulshale_wasm_manifest::capability(i, f)
                .is_some_and(|c| granted.iter().any(|g| g == c))
        };
        glue::link(&mut linker, &self.tables, &allow).map_err(|e| format!("{e:#}"))?;
        let pre = linker
            .instantiate_pre(&compiled)
            .map_err(|e| newer(&imported).unwrap_or_else(|| format!("{e:#}")))?;
        let knows_unjoined =
            engine::reads_field(&compiled, engine, "connection-close-event-joined");
        engine::guest_added()?;
        let guest = Arc::new(Guest::new(
            manifest,
            path.to_owned(),
            sha256,
            component.lang,
            guest::Access {
                granted,
                limits,
                closed,
                kept,
                knows_unjoined,
            },
            &self.dir,
            pre,
        ));
        let r = self.start(&guest, state, ctx);
        if let Err(e) = r {
            guest.mark_stopped();
            guest.set_status(GuestStatus::Removed);
            guest.drop_instances(ctx);
            if guest.child() != 0 {
                // SAFETY: the host's table.
                let _ = unsafe { (self.hosting.remove_child)(self.id, guest.child()) };
            }
            guest.end_shared();
            engine::guest_removed();
            return Err(e);
        }
        self.guests
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Arc::clone(&guest));
        Ok(guest)
    }

    fn start(&self, guest: &Arc<Guest>, state: Option<Vec<u8>>, ctx: Ctx) -> Result<(), NotLoaded> {
        let info = guest.create().map_err(|f| f.message)?;
        let m = &guest.manifest;
        let authors = m.authors.join(", ");
        let mut flags = info.flags & CHILD_FLAGS;
        if m.separate_values {
            flags |= child_flag::SEPARATE_VALUES;
            if !self.asks_for_values {
                native::warn(&format!(
                    "{}: it expects each world to have its own game rules, weather, time and \
                     difficulty, and this server does not take the wish of a WebAssembly plugin: \
                     set `separate-values = true` under [worlds] in soulshale.toml",
                    m.id
                ));
            }
        }
        let spec = ChildPlugin {
            size: soulshale_abi::size_of::<ChildPlugin>(),
            id: Str::new(&m.id),
            name: Str::new(&m.name),
            version: Str::new(&m.version),
            description: Str::new(&m.description),
            authors: Str::new(&authors),
            website: Str::new(&m.website),
            group: Str::new("WASM"),
            flags,
            sha256: Str::new(&guest.sha256),
        };
        let mut child: PluginId = 0;
        // SAFETY: the host's table; the record and its strings live during the call.
        let s = unsafe { (self.hosting.add_child)(self.id, &raw const spec, &raw mut child) };
        self.switches.set_off(&guest.id, s == status::DENIED);
        if s != status::OK {
            let why = native::last_error(self.root).unwrap_or_else(|| format!("status {s}"));
            return Err(if s == status::DENIED {
                NotLoaded::Off(why)
            } else {
                NotLoaded::Failed(why)
            });
        }
        guest.set_child(child);
        self.tell_events_minor(guest);
        self.tell_rights(guest);
        self.translations(guest);
        guest.load().map_err(|f| {
            if f.code == status::PANICKED {
                crashes::crashed(&self.dir, &guest.id);
            }
            format!("its load failed: {}", f.message)
        })?;
        // As a native reload: the state of the build before after `load`, before `enable`.
        if let Some(state) = state {
            guest.restore_state(state);
        }
        if self.enabled.load(Ordering::Acquire) {
            self.enable_guest(guest, ctx)?;
        }
        Ok(())
    }

    /// Asks for `soulshale.events` in the name of a guest, with the minor it was built for: the
    /// server keeps events from a plugin that is too old to know what they mean (`PORTAL_CREATE`
    /// of the End's exit portal). The layer's own request counts for the layer only.
    fn tell_events_minor(&self, guest: &Guest) {
        const NAME: &str = Events::NAME;
        let Some(&built_for) = guest.manifest.api.get(NAME) else {
            return;
        };
        let minor = built_for.min(layer_minor(NAME).unwrap_or(0));
        // SAFETY: the host's root table; the layer has the table already.
        let _ = unsafe { native::interface::<Events>(self.root, guest.child(), NAME, minor) };
    }

    /// Tells the server the dangerous capabilities of a guest: it decides by them which functions
    /// of other plugins the guest may call. Until then it refuses every restricted one.
    pub(crate) fn tell_rights(&self, guest: &Guest) {
        let (Some(hosting), child) = (self.rights, guest.child()) else {
            return;
        };
        // The server has already removed the child of a crashed guest.
        if child == 0 || guest.status() == GuestStatus::Red {
            return;
        }
        let rights = {
            let perms = self.perms.lock().unwrap_or_else(PoisonError::into_inner);
            perms.rights(&guest.id, &guest.granted)
        };
        // An older server opens nothing for a right with an API's name and may refuse them all for
        // a long one.
        let rights: Vec<Str> = rights
            .iter()
            .filter(|r| {
                self.api_rights
                    || !soulshale_wasm_manifest::called(r).is_some_and(|to| to.contains(':'))
            })
            .map(|r| Str::new(r))
            .collect();
        let record = ChildRights {
            size: soulshale_abi::size_of::<ChildRights>(),
            rights: Items::new(&rights),
            grant: Str::new("/wasm grant"),
        };
        // SAFETY: the host's table; the record and its strings live during the call.
        let s = unsafe { (hosting.set_child_rights)(self.id, child, &raw const record) };
        if s != status::OK {
            let why = native::last_error(self.root).unwrap_or_else(|| format!("status {s}"));
            native::warn(&format!(
                "{}: the server did not take its capabilities, so it may not call restricted \
                 functions of other plugins: {why}",
                guest.id
            ));
        }
    }

    /// Registers a guest's language files as its child's translations, as the server reads a
    /// native package's `lang/` before its `load`. A file the server refuses is logged.
    fn translations(&self, guest: &Guest) {
        if guest.lang.is_empty() {
            return;
        }
        let Some(t) = self.tables.translations else {
            native::warn(&format!(
                "{}: this server does not translate plugin texts; its lang/ files are unused",
                guest.id
            ));
            return;
        };
        for (locale, json) in &guest.lang {
            // SAFETY: the host's table; the string and bytes live during the call.
            let s = unsafe { (t.add)(guest.child(), Str::new(locale), Bytes::new(json)) };
            if s != status::OK {
                let why = native::last_error(self.root).unwrap_or_else(|| format!("status {s}"));
                native::warn(&format!("{}: lang/{locale}.json: {why}", guest.id));
            }
        }
    }

    fn enable_guest(&self, guest: &Arc<Guest>, ctx: Ctx) -> Result<(), String> {
        // From now on it may call other plugins. A server before `soulshale.hosting` 1.6 refuses
        // the state and such calls (`WRONG_PHASE`), as during `load`.
        self.child_state(guest.child(), child_state::ENABLING);
        rt::as_guest(ctx, guest.child(), || guest.enable(ctx)).map_err(|f| {
            if f.code == status::PANICKED {
                crashes::crashed(&self.dir, &guest.id);
            }
            format!("its enable failed: {}", f.message)
        })?;
        if guest.status() == GuestStatus::Loading {
            guest.set_status(GuestStatus::Enabled);
            self.child_state(guest.child(), child_state::ENABLED);
            crashes::started(&self.dir, &guest.id);
            Ok(())
        } else {
            Err("it crashed while starting".to_owned())
        }
    }

    /// Stops a guest: `disable` (and its state for the next build), its handles released,
    /// its child removed. A crashed guest gets no more calls.
    fn stop(&self, guest: &Arc<Guest>, ctx: Ctx, keep_state: bool) -> Option<Vec<u8>> {
        self.end_guest(guest, ctx, keep_state, false)
    }

    /// [`Layer::stop`]; with `hears` the guest still gets the calls it asked for after the last
    /// save ([`last_save`]).
    fn end_guest(
        &self,
        guest: &Arc<Guest>,
        ctx: Ctx,
        keep_state: bool,
        hears: bool,
    ) -> Option<Vec<u8>> {
        if !guest.mark_stopped() {
            return None;
        }
        // What it has still to hear comes before its last calls.
        rt::as_guest(ctx, guest.child(), || guest.end_backlog(self, ctx));
        let was = guest.status();
        let mut state = None;
        if matches!(
            was,
            GuestStatus::Enabled | GuestStatus::Disabled | GuestStatus::Loading
        ) {
            if keep_state {
                state = guest.save_state();
            }
            if let Err(f) = rt::as_guest(ctx, guest.child(), || guest.disable(ctx)) {
                native::warn(&format!("{}: its disable failed: {}", guest.id, f.message));
            }
        }
        let hears = hears && guest.status() != GuestStatus::Red && self.last_saves.has(guest);
        if was != GuestStatus::Red {
            guest.set_status(GuestStatus::Removed);
        }
        self.child_state(guest.child(), child_state::DISABLED);
        if hears {
            guest.rest(ctx);
        } else {
            self.last_saves.forget(guest);
            guest.drop_instances(ctx);
        }
        if guest.child() != 0 {
            // SAFETY: the host's table.
            let _ = unsafe { (self.hosting.remove_child)(self.id, guest.child()) };
        }
        if hears {
            guest.end_child();
        }
        guest.end_shared();
        engine::guest_removed();
        state
    }

    /// Takes a stopped guest off the list.
    fn remove(&self, guest: &Arc<Guest>) {
        self.guests
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|g| !Arc::ptr_eq(g, guest));
    }

    /// Compiles the files that need it on another thread and does `action` again after that;
    /// false when nothing needs it: compiling takes seconds, which no tick should wait for.
    fn compile_first(&self, paths: impl Iterator<Item = PathBuf>, action: Action) -> bool {
        let cache = self.dir.join(".cache");
        let new: Vec<Vec<u8>> = paths
            .filter_map(|p| self.read_file(&p).ok())
            .filter(|b| engine::needs_compiling(b, &cache))
            .collect();
        !new.is_empty()
            && engine::prepare(new, cache, move || {
                if let Some(layer) = layer() {
                    layer.defer(action);
                }
            })
    }

    /// Reloads `id` (or every guest and file): stops the loaded build and loads the file.
    fn reload(&self, id: Option<&str>, ctx: Ctx, reply: command::Reply) {
        if let Ok(p) = perms::Perms::load(&self.dir) {
            *self.perms.lock().unwrap_or_else(PoisonError::into_inner) = p;
            // Also of the plugins that are not reloaded now: what the operator took back counts.
            for guest in command::loaded(self) {
                self.tell_rights(&guest);
            }
            // `max-file` may have changed.
            let mut ids = self.ids.lock().unwrap_or_else(PoisonError::into_inner);
            ids.clear();
        }
        let targets: Vec<(String, Option<PathBuf>)> = match id {
            Some(name) => match self.find(name) {
                Some((id, path)) => vec![(id, Some(path))],
                None => vec![(name.to_owned(), None)],
            },
            None => {
                let files = self.files();
                let guests = self.guests.read().unwrap_or_else(PoisonError::into_inner);
                let ids: Vec<String> = guests.iter().map(|g| g.id.clone()).collect();
                drop(guests);
                let loaded = ids.into_iter().map(|id| {
                    let path = self.file_of(&id, &files).cloned();
                    (id, path)
                });
                let mut targets: Vec<_> = loaded.collect();
                for (id, path) in files {
                    if !targets.iter().any(|(_, p)| p.as_ref() == Some(&path)) {
                        targets.push((id, Some(path)));
                    }
                }
                targets
            }
        };
        let again = Action::Reload(id.map(str::to_owned), reply);
        if self.compile_first(targets.iter().filter_map(|(_, path)| path.clone()), again) {
            return;
        }
        // Another file with the id of a running guest does not stop it: its load is refused.
        let stops = |id: &str, path: Option<&PathBuf>| {
            self.guest(id).filter(|g| {
                let other = path.is_some_and(|p| *p != g.file);
                !(other && g.file.exists())
            })
        };
        let old: Vec<_> = targets
            .iter()
            .filter_map(|(id, path)| stops(id, path.as_ref()))
            .collect();
        if self.wait_for_tasks(&old, || Action::Reload(id.map(str::to_owned), reply)) {
            return;
        }
        self.switches.forget_gone();
        for (id, path) in targets {
            let old = stops(&id, path.as_ref());
            let state = old.as_ref().and_then(|g| {
                let state = self.stop(g, ctx, true);
                self.remove(g);
                state
            });
            let Some(path) = path else {
                reply.send(&command::text::removed(&id, old.is_some()));
                self.switches.end(&id, false, Some("its file is gone"));
                continue;
            };
            crashes::clear(&self.dir, &id);
            self.load_reply(&path, &id, state, ctx, reply);
        }
        engine::forget_prepared();
    }

    /// Loads a file and answers how that went.
    fn load_reply(
        &self,
        path: &Path,
        name: &str,
        state: Option<Vec<u8>>,
        ctx: Ctx,
        reply: command::Reply,
    ) {
        let failed = match self.load_file(path, state, ctx) {
            Ok(g) => {
                reply.send(&command::text::started(&g));
                None
            }
            Err(NotLoaded::Off(why)) => Some(why),
            Err(NotLoaded::Failed(e)) => {
                native::error(&format!("{}: not loaded: {e}", path.display()));
                Some(e)
            }
        };
        if let Some(why) = &failed {
            reply.send(&command::text::failed(name, why));
        }
        self.switches.end(name, true, failed.as_deref());
    }

    /// Removes a crashed guest and lets it start again later. One whose events stay cancelled
    /// keeps its handlers until then.
    fn teardown(&self, id: &str, ctx: Ctx) {
        let Some(g) = self.guest(id).filter(|g| g.status() == GuestStatus::Red) else {
            return;
        };
        if g.guards() {
            g.drop_instances(ctx);
            native::warn(&format!(
                "{id} is crashed: {} stay cancelled until it runs again",
                g.manifest.cancel_on_crash.join(", ")
            ));
        } else {
            self.stop(&g, ctx, false);
        }
        if !g.limits.restart || !self.enabled.load(Ordering::Acquire) {
            return;
        }
        let now = Instant::now();
        let count = {
            let mut restarts = self.restarts.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = restarts.entry(id.to_owned()).or_insert((0, now));
            if now.duration_since(entry.1) > FORGIVEN {
                entry.0 = 0;
            }
            *entry = (entry.0 + 1, now);
            entry.0
        };
        let Some(seconds) = RESTARTS.get(count - 1) else {
            native::error(&format!(
                "{id} crashed {count} times and stays off until `/wasm reload {id}`"
            ));
            return;
        };
        native::warn(&format!("{id} starts again in {seconds} seconds"));
        let user = Box::into_raw(Box::new(Arc::downgrade(&g))).cast();
        if !self.schedule(
            owner::GLOBAL,
            seconds * 20,
            restart,
            user,
            Some(drop_restart),
        ) {
            // SAFETY: made above; the server refused the task and did not take it.
            unsafe { drop_restart(user) };
        }
    }

    /// Whether a guest that is going to be stopped still runs a background task: the server would
    /// wait for it. No new one starts from then on, in none of them.
    fn wait_for_tasks(&self, guests: &[Arc<Guest>], again: impl FnOnce() -> Action) -> bool {
        let busy = guests.iter().filter(|g| g.end_tasks()).count();
        if busy > 0 {
            self.defer_for(TASKS_END, again());
        }
        busy > 0
    }

    fn run_action(&self, action: Action, ctx: Ctx) {
        match action {
            Action::Teardown(id) => {
                let guest = self.guest(&id);
                if !self.wait_for_tasks(guest.as_slice(), || Action::Teardown(id.clone())) {
                    self.teardown(&id, ctx);
                }
            }
            Action::TurnOff(id, reply) => {
                let guest = self.guest(&id);
                if !self.wait_for_tasks(guest.as_slice(), || Action::TurnOff(id.clone(), reply)) {
                    self.turn_off(&id, ctx, reply);
                }
            }
            Action::TurnOn(id, reply) => self.turn_on(id, ctx, reply),
            Action::Reload(id, reply) => {
                let id = id.map(|name| self.find(&name).map_or(name, |(id, _)| id));
                let mut restarts = self.restarts.lock().unwrap_or_else(PoisonError::into_inner);
                restarts.retain(|r, _| id.as_ref().is_some_and(|id| id != r));
                drop(restarts);
                self.reload(id.as_deref(), ctx, reply);
            }
            Action::Load(path, reply) => {
                let again = Action::Load(path.clone(), reply);
                if !self.compile_first(std::iter::once(path.clone()), again) {
                    self.load_reply(&path, &files::stem(&path), None, ctx, reply);
                    engine::forget_prepared();
                }
            }
            Action::Restart(guest) => {
                let Some(g) = guest.upgrade() else { return };
                let same = self.guest(&g.id).is_some_and(|x| Arc::ptr_eq(&x, &g));
                if same && g.status() == GuestStatus::Red {
                    self.reload(Some(&g.id), ctx, command::Reply::Console);
                }
            }
        }
    }
}

unsafe extern "C" fn restart(user: *mut core::ffi::c_void, _ctx: Ctx) -> Status {
    // SAFETY: the guest of `teardown`, alive until `drop_restart`.
    if let (Some(guest), Some(layer)) = (unsafe { user.cast::<Weak<Guest>>().as_ref() }, layer()) {
        layer.defer(Action::Restart(guest.clone()));
    }
    status::OK
}

unsafe extern "C" fn drop_restart(user: *mut core::ffi::c_void) {
    // SAFETY: made by `teardown`; dropped once.
    drop(unsafe { Box::from_raw(user.cast::<Weak<Guest>>()) });
}

/// A manifest whose texts are plain lines: they show up in the console and in `/plugins`.
pub(crate) fn tidy(mut m: soulshale_wasm_manifest::Manifest) -> soulshale_wasm_manifest::Manifest {
    for text in [
        &mut m.name,
        &mut m.version,
        &mut m.description,
        &mut m.website,
    ] {
        *text = clean::line(clean::cut(text, 1024));
    }
    for author in &mut m.authors {
        *author = clean::line(clean::cut(author, 256));
    }
    m.optional_permissions = std::mem::take(&mut m.optional_permissions)
        .into_iter()
        .map(|(capability, reason)| {
            let line = |text: &str| clean::line(clean::cut(text, 256));
            (line(&capability), line(&reason))
        })
        .collect();
    m
}

/// The SHA-256 of bytes as lowercase hex.
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

unsafe extern "C" fn run_actions(_user: *mut core::ffi::c_void, ctx: Ctx) -> Status {
    let Some(layer) = layer() else {
        return status::OK;
    };
    layer.queued.store(false, Ordering::Release);
    let actions =
        std::mem::take(&mut *layer.actions.lock().unwrap_or_else(PoisonError::into_inner));
    let mut actions = actions.into_iter();
    while let Some(action) = actions.next() {
        if std::panic::catch_unwind(AssertUnwindSafe(|| layer.run_action(action, ctx))).is_err() {
            native::error("the layer panicked while it reloaded or removed a plugin");
        }
        // One that waits for a background task keeps its place: turning a plugin off and on again
        // must not end the other way round.
        if layer.queued.load(Ordering::Acquire) {
            let mut later = layer.actions.lock().unwrap_or_else(PoisonError::into_inner);
            later.extend(actions);
            break;
        }
    }
    status::OK
}

/// The crash-loop rule: a guest that crashed while starting at the last two starts is
/// skipped once.
mod crashes {
    use std::path::{Path, PathBuf};

    fn file(dir: &Path, id: &str) -> PathBuf {
        dir.join(".cache").join(format!("{id}.crashes"))
    }

    fn count(dir: &Path, id: &str) -> u32 {
        std::fs::read_to_string(file(dir, id))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    }

    /// Whether to skip `id` now (and forget its crashes, so it loads next time).
    pub fn skip(dir: &Path, id: &str) -> bool {
        if count(dir, id) >= 2 {
            clear(dir, id);
            return true;
        }
        false
    }

    /// `id` crashed while starting.
    pub fn crashed(dir: &Path, id: &str) {
        let _ = std::fs::create_dir_all(dir.join(".cache"));
        let _ = std::fs::write(file(dir, id), format!("{}", count(dir, id) + 1));
    }

    /// `id` started.
    pub fn started(dir: &Path, id: &str) {
        clear(dir, id);
    }

    /// Forgets the crashes of `id`.
    pub fn clear(dir: &Path, id: &str) {
        let _ = std::fs::remove_file(file(dir, id));
    }
}

/// The minor of `interface` this layer offers its guests.
fn layer_minor(interface: &str) -> Option<u16> {
    soulshale_wasm_manifest::INTERFACES
        .iter()
        .find(|(name, _, _)| *name == interface)
        .map(|(_, _, minor)| *minor)
}

/// Why a guest does not fit when it imports an interface newer than this layer's.
fn newer(imported: &BTreeMap<String, u16>) -> Option<String> {
    imported.iter().find_map(|(name, minor)| {
        let has = layer_minor(name).filter(|has| has < minor)?;
        Some(format!(
            "it needs {name} 2.{minor} or newer, and this WebAssembly layer has 2.{has} (update \
             the layer)"
        ))
    })
}

impl Layer {
    /// A guest crashed in `load` or `enable`.
    pub fn crashed_at_start(&self, id: &str) {
        crashes::crashed(&self.dir, id);
    }
}

// ---- The native plugin ----

/// The layer's info record.
struct Info(PluginInfo);

// SAFETY: the record holds pointers to static strings and functions only.
unsafe impl Sync for Info {}

static INFO: Info = Info(PluginInfo {
    size: soulshale_abi::size_of::<PluginInfo>(),
    abi_major: ABI_MAJOR,
    abi_minor: ABI_MINOR,
    panic_strategy: panic_strategy::UNWIND,
    data_version: 0,
    sdk_version: Str::new(concat!("soulshale-wasm ", env!("CARGO_PKG_VERSION"))),
    target: Str::new(env!("SOULSHALE_WASM_TARGET")),
    // `enable` and `disable` with every world, for guests that save one there.
    flags: plugin_flag::REGION_SAFE | plugin_flag::EXCLUSIVE_LIFECYCLE,
    load: plugin_load,
    enable: plugin_enable,
    disable: plugin_disable,
    save_state: None,
    restore_state: None,
});

/// The layer's entry point.
#[unsafe(no_mangle)]
pub extern "C" fn soulshale_plugin_abi() -> *const PluginInfo {
    &raw const INFO.0
}

fn guard(what: &str, f: impl FnOnce() -> Status) -> Status {
    std::panic::catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
        native::error(&format!("the layer panicked in {what}"));
        status::PANICKED
    })
}

unsafe extern "C" fn plugin_load(root: *const HostRoot, plugin: PluginId) -> Status {
    guard("load", || {
        // SAFETY: the host passes its root table, valid for the process.
        let Some(root) = (unsafe { root.as_ref() }) else {
            return status::INVALID_ARGUMENT;
        };
        match init(root, plugin) {
            Ok(layer) => {
                command::register(layer);
                layer.offer_switches();
                for (id, path) in layer.present() {
                    // The server names the ones that are off itself.
                    if let Err(NotLoaded::Failed(e)) =
                        layer.load_file(&path, None, core::ptr::null_mut())
                    {
                        native::error(&format!("{id}: not loaded: {e}"));
                    }
                }
                let mut files = layer.files.lock().unwrap_or_else(PoisonError::into_inner);
                files.started();
                drop(files);
                status::OK
            }
            Err(e) => {
                native::log(root, plugin, soulshale_abi::log_level::ERROR, &e);
                status::UNSUPPORTED
            }
        }
    })
}

fn init(root: &'static HostRoot, plugin: PluginId) -> Result<&'static Layer, String> {
    // SAFETY: the host's root table.
    let hosting = unsafe { native::interface::<Hosting>(root, plugin, "soulshale.hosting", 1) }
        .ok_or("the server lacks soulshale.hosting 2.1 (update the server)")?;
    // SAFETY: as above.
    let locks = unsafe { native::interface::<Hosting>(root, plugin, "soulshale.hosting", 4) };
    // SAFETY: as above.
    let rights = unsafe { native::interface::<Hosting>(root, plugin, "soulshale.hosting", 5) };
    // SAFETY: as above.
    let api_rights = unsafe { native::interface::<Hosting>(root, plugin, "soulshale.hosting", 6) };
    // SAFETY: as above.
    let values = unsafe { native::interface::<Hosting>(root, plugin, "soulshale.hosting", 7) };
    // SAFETY: as above.
    let gates = unsafe { native::interface::<Hosting>(root, plugin, "soulshale.hosting", 8) };
    // SAFETY: as above.
    let speaks = unsafe { native::interface::<Hosting>(root, plugin, "soulshale.hosting", 9) };
    // SAFETY: as above.
    let scheduler =
        unsafe { native::interface::<Scheduler>(root, plugin, "soulshale.scheduler", 0) }
            .ok_or("the server lacks soulshale.scheduler")?;
    // SAFETY: as above.
    let tables = unsafe { glue::Tables::fetch(root, plugin) };
    // The first version is enough for the layer: an older server only lacks what is new.
    // SAFETY: as above.
    let lifecycle =
        unsafe { native::interface::<Lifecycle>(root, plugin, "soulshale.lifecycle", 0) }
            .ok_or("the server lacks soulshale.lifecycle")?;
    // SAFETY: the host's table; the buffer lives during the call.
    let dir = native::read_string(|b| unsafe { (lifecycle.data_dir)(plugin, b) })
        .map_err(|s| format!("no data folder (status {s})"))?;
    let dir = PathBuf::from(dir);
    let _ = std::fs::create_dir_all(dir.join(".cache"));
    let perms = perms::Perms::load(&dir)?;
    let files = files::Files::load(&dir);
    let new = Layer {
        root,
        id: plugin,
        tables,
        hosting,
        locks,
        rights,
        api_rights: api_rights.is_some(),
        asks_for_values: values.is_some(),
        gates,
        speaks,
        scheduler,
        dir,
        domains: Domains::default(),
        guests: RwLock::new(Vec::new()),
        perms: Mutex::new(perms),
        files: Mutex::new(files),
        ids: Mutex::default(),
        restarts: Mutex::default(),
        callbacks: shared::Registry::default(),
        last_saves: last_save::LastSaves::default(),
        switches: switch::Switches::default(),
        actions: Mutex::new(Vec::new()),
        queued: AtomicBool::new(false),
        enabled: AtomicBool::new(false),
    };
    if LAYER.set(new).is_err() {
        return Err("the layer is loaded twice in one process".to_owned());
    }
    layer().ok_or_else(|| "no layer".to_owned())
}

unsafe extern "C" fn plugin_enable(ctx: Ctx) -> Status {
    guard("enable", || {
        let Some(layer) = layer() else {
            return status::OK;
        };
        layer.enabled.store(true, Ordering::Release);
        let guests: Vec<Arc<Guest>> = layer
            .guests
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for g in guests.iter().filter(|g| g.status() == GuestStatus::Loading) {
            if let Err(e) = layer.enable_guest(g, ctx) {
                native::error(&format!("{}: not started: {e}", g.id));
                layer.stop(g, ctx, false);
                layer.remove(g);
            }
        }
        status::OK
    })
}

unsafe extern "C" fn plugin_disable(ctx: Ctx) -> Status {
    guard("disable", || {
        let Some(layer) = layer() else {
            return status::OK;
        };
        layer.enabled.store(false, Ordering::Release);
        let guests =
            std::mem::take(&mut *layer.guests.write().unwrap_or_else(PoisonError::into_inner));
        for g in guests.iter().rev() {
            layer.end_guest(g, ctx, false, true);
        }
        status::OK
    })
}
