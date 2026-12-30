//! A loaded guest: its compiled component, its instances (one, or one per owner), its state
//! and statistics, and every entry into it — callbacks from the host and the lifecycle.

use std::any::Any;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock, TryLockError};
use std::time::Instant;

use soulshale_abi::{Ctx, PluginId, log_level, owner, status};
use soulshale_wasm_manifest::{Manifest, Threading};
use wasmtime::component::{ComponentNamedList, ComponentType, InstancePre, Lift, Lower, TypedFunc};
use wasmtime::{Store, UpdateDeadline};
use wasmtime_wasi::{FsPerms, WasiCtxBuilder};

use crate::backlog::Backlog;
use crate::domain::{Domain, Hold, OwnerKey};
use crate::enter;
use crate::folder::Folder;
use crate::freed::Freed;
use crate::glue::{Error, Exports};
use crate::guard::Closed;
use crate::joins::Joins;
use crate::logpipe::GuestLog;
use crate::patience::{Late, Patience};
use crate::quota;
use crate::rt::{Callback, Cx, Fail};
use crate::server_wait::Wait;
use crate::state::{Deadline, Frame, Limiter, Raw, Replay, State};

/// Every how many calls a guest's callback time is measured.
const SAMPLE: u64 = 16;

/// The most bytes of a crash that are kept and logged.
const MAX_CRASH: usize = 8 << 10;

/// The most open files and streams of an instance.
const MAX_RESOURCES: usize = 1024;

/// The flag of [`GuestInfo::flags`] of a guest whose adapter or SDK takes the all-zero UUID in a
/// callback for "no player" (null natively). One built before that would take it for a player, so
/// it is not asked without one. Not one of the ABI's `plugin_flag`.
pub const NO_PLAYER: u32 = 1 << 31;

/// Which instance a callback belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Bound {
    /// The one instance of a shared guest.
    Any,
    /// A per-owner guest's registration in `load` or `enable`, by number: every instance has
    /// its own (the template's, or the one its replay recorded).
    Template(u32),
    /// A per-owner guest's registration at run time: only its instance's owner calls it.
    Instance(OwnerKey),
}

/// The state of a guest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Status {
    /// In `load` or `enable`.
    Loading = 0,
    /// Running.
    Enabled = 1,
    /// Disabled by the operator.
    Disabled = 2,
    /// Crashed (a trap): disabled until it is reloaded.
    Red = 3,
    /// Removed or being removed.
    Removed = 4,
}

impl Status {
    fn from_u8(v: u8) -> Status {
        match v {
            0 => Status::Loading,
            1 => Status::Enabled,
            2 => Status::Disabled,
            3 => Status::Red,
            _ => Status::Removed,
        }
    }

    /// Its name.
    pub fn name(self) -> &'static str {
        match self {
            Status::Loading => "loading",
            Status::Enabled => "enabled",
            Status::Disabled => "disabled",
            Status::Red => "crashed",
            Status::Removed => "removed",
        }
    }
}

/// What a guest did, for `/wasm info`.
#[derive(Debug, Default)]
pub struct Stats {
    /// Entries into the guest.
    pub calls: AtomicU64,
    /// Nanoseconds spent in its callbacks (host calls included), from every 16th call.
    pub time_ns: AtomicU64,
    /// Host calls the guest made.
    pub host_calls: AtomicU64,
    /// Callbacks skipped because the guest was already running on the thread (re-entry).
    pub reentry: AtomicU64,
    /// Calls given up because the plugin could not run while the server waited for them.
    pub refused: AtomicU64,
    /// Callbacks skipped because they belong to another owner's instance.
    pub other_owner: AtomicU64,
    /// Soft deadlines reached.
    pub soft: AtomicU64,
}

/// A guest's deadlines and memory, after the operator's caps.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Bytes of linear memory.
    pub memory: usize,
    /// Soft and hard deadline of world callbacks, in milliseconds.
    pub tick: (u64, u64),
    /// Soft and hard deadline of the lifecycle and global callbacks, in milliseconds.
    pub lifecycle: (u64, u64),
    /// Soft and hard deadline of callbacks on the main thread, in milliseconds.
    pub global: (u64, u64),
    /// The share of the time the server's ticks may wait for it over long, in percent.
    pub load: u64,
    /// Bytes its folder may grow to.
    pub storage: u64,
    /// Files and folders in its folder.
    pub files: u64,
    /// Lines a second it may log over long.
    pub log_lines: u32,
    /// Whether it starts again by itself after a crash.
    pub restart: bool,
}

/// What a guest may do: the operator's decisions and its manifest's.
#[derive(Debug)]
pub struct Access {
    /// The capabilities it has.
    pub granted: Vec<String>,
    /// Its limits.
    pub limits: Limits,
    /// The events that are cancelled while it is crashed.
    pub closed: Vec<Closed>,
    /// The kinds of events that wait for it while it is busy, instead of the server.
    pub kept: Vec<u32>,
    /// [`Guest::knows_unjoined`].
    pub knows_unjoined: bool,
}

/// What a guest reports about itself (`lifecycle.info`).
#[derive(Clone, Debug, ComponentType, Lift, Lower)]
#[component(record)]
pub struct GuestInfo {
    /// The minor version of the ABI it was built against.
    #[component(name = "abi-minor")]
    pub abi_minor: u16,
    /// Bits of `plugin_flag`.
    #[component(name = "flags")]
    pub flags: u32,
    /// The SDK that built it.
    #[component(name = "sdk-version")]
    pub sdk_version: String,
    /// The data version of a provider.
    #[component(name = "data-version")]
    pub data_version: i32,
    /// It keeps state over a reload.
    #[component(name = "save-state")]
    pub save_state: bool,
    /// It takes over state.
    #[component(name = "restore-state")]
    pub restore_state: bool,
}

/// The recorded registration results of a template.
type Records = Vec<Box<dyn Any + Send + Sync>>;

type Lc<P, R> = Option<TypedFunc<P, (Result<R, Error>,)>>;

/// The lifecycle exports.
pub struct Lifecycle {
    info: Option<TypedFunc<(), (Option<GuestInfo>,)>>,
    load: Lc<(crate::glue::Owner,), ()>,
    enable: Lc<(), ()>,
    disable: Lc<(), ()>,
    save_state: Lc<(), Vec<u8>>,
    restore_state: Lc<(Vec<u8>,), ()>,
}

impl Lifecycle {
    fn new(store: &mut Store<State>, instance: &wasmtime::component::Instance) -> Lifecycle {
        let iface = instance.get_export_index(&mut *store, None, "soulshale:guest/lifecycle");
        let i = iface.as_ref();
        Lifecycle {
            info: crate::rt::typed(store, instance, i, "info"),
            load: crate::rt::typed(store, instance, i, "load"),
            enable: crate::rt::typed(store, instance, i, "enable"),
            disable: crate::rt::typed(store, instance, i, "disable"),
            save_state: crate::rt::typed(store, instance, i, "save-state"),
            restore_state: crate::rt::typed(store, instance, i, "restore-state"),
        }
    }
}

/// An instance of a guest.
pub struct Slot {
    /// Its store; locked while a call runs in it.
    pub(crate) store: Mutex<Store<State>>,
    exports: Exports,
    life: Lifecycle,
}

/// One entry into a guest instance: what the generated calls use.
pub struct Entry<'a> {
    store: &'a mut Store<State>,
    exports: &'a Exports,
    trapped: Option<String>,
}

impl Entry<'_> {
    /// A conversion context whose handles from the host are borrowed for this callback.
    pub fn cx_borrowed(&mut self) -> Cx<'_> {
        Cx::new(self.store.data_mut(), false)
    }

    /// The instance's state.
    pub fn state(&self) -> &State {
        self.store.data()
    }

    /// The guest's callback exports.
    pub fn exports(&self) -> &Exports {
        self.exports
    }

    /// Calls a guest export; a trap ends the entry with `ERROR` and turns the guest red.
    pub fn call<P, R>(&mut self, f: &TypedFunc<P, R>, args: P) -> Result<R, Fail>
    where
        P: ComponentNamedList + Lower + Send + Sync,
        R: ComponentNamedList + Lift + Send + Sync,
    {
        if let Some(t) = &self.trapped {
            return Err(Fail::new(status::ERROR, t.clone()));
        }
        f.call(&mut *self.store, args).map_err(|e| {
            let message = format!("{e:?}");
            self.trapped = Some(message.clone());
            Fail::new(status::ERROR, message)
        })
    }

    /// Whether the guest crashed in this entry.
    pub fn crashed(&self) -> bool {
        self.trapped.is_some()
    }

    /// The block to pack an event into (empty; give it back with [`Entry::give_pack`]).
    pub fn take_pack(&mut self) -> Vec<u8> {
        let mut buf = std::mem::take(&mut self.store.data_mut().pack);
        buf.clear();
        buf
    }

    /// Keeps the block for the next packed event.
    pub fn give_pack(&mut self, buf: Vec<u8>) {
        self.store.data_mut().pack = buf;
    }

    /// Names the record of the event the running callback delivers (null: none).
    pub fn set_event(&mut self, event: Raw, record: u32) {
        if let Some(frame) = self.store.data_mut().frames.last_mut() {
            frame.event = (event, record);
        }
    }

    /// Names the packet the running callback sees (null: none).
    pub fn set_packet(&mut self, packet: Raw) {
        if let Some(frame) = self.store.data_mut().frames.last_mut() {
            frame.packet = packet;
        }
    }

    /// The records of the running callback that got fields after their release.
    pub fn set_params(&mut self, params: [(Raw, u32); 2]) {
        if let Some(frame) = self.store.data_mut().frames.last_mut() {
            frame.params = params;
        }
    }

    /// The failure of a callback that answered `code`, which the ABI names as one of its answers
    /// (no such placeholder): the console says nothing.
    pub fn declined(&mut self, code: i32) -> Fail {
        Fail::new(code, "")
    }

    /// The failure of a callback that answered `code`, with the reason the guest gives.
    pub fn failed(&mut self, code: i32) -> Fail {
        let message = match self.exports.last_error {
            Some(f) => self.call(&f, ()).map_or_else(|f| f.message, |(m,)| m),
            None => format!("status {code}"),
        };
        if !message.is_empty() {
            let log = &self.state().log;
            log.write(log_level::ERROR, &format!("a callback failed: {message}"));
        }
        Fail::new(code, message)
    }
}

/// A loaded guest.
pub struct Guest {
    /// Its id.
    pub id: String,
    /// Its manifest.
    pub manifest: Manifest,
    /// Its file.
    pub file: PathBuf,
    /// The SHA-256 of its file.
    pub sha256: String,
    /// The capabilities it has.
    pub granted: Vec<String>,
    /// Its language files (locale and JSON), registered before each `load`.
    pub lang: Vec<(String, Vec<u8>)>,
    /// Its limits.
    pub limits: Limits,
    /// Its child id (0 until it has one).
    child: Arc<AtomicU32>,
    status: AtomicU8,
    /// What it did.
    pub stats: Stats,
    /// What it reported about itself.
    pub info: Mutex<Option<GuestInfo>>,
    /// Why it crashed.
    pub crash: Mutex<Option<String>>,
    pre: InstancePre<State>,
    slots: RwLock<Vec<(OwnerKey, Arc<Slot>)>>,
    records: Mutex<Records>,
    results: Mutex<Option<Arc<Records>>>,
    warned: AtomicBool,
    /// [`Guest::tell_refused`] did.
    told_refused: AtomicBool,
    /// [`Guest::tell_late`] did.
    told_late: AtomicBool,
    stopped: AtomicBool,
    /// The capabilities the console already said it lacks.
    lacking: Mutex<Vec<&'static str>>,
    /// Its commands and chat renderers.
    pub(crate) shared: Mutex<crate::shared::Numbers>,
    /// How many callbacks it has registered, with those whose data it has still to free.
    pub callbacks: AtomicUsize,
    /// The data of callbacks the host freed.
    pub freed: Freed,
    /// The events that are cancelled while it is crashed.
    pub closed: Vec<Closed>,
    /// The kinds of events that wait for it in `backlog` while it is busy, instead of the server.
    pub kept: Vec<u32>,
    /// Whether it can tell the end of a login whose player never joined from a player who left
    /// (`ConnectionCloseEvent.joined`): only then does it hear of such logins.
    pub knows_unjoined: bool,
    /// What it has still to hear.
    pub(crate) backlog: Backlog,
    /// The server's questions whether a player may join now.
    pub(crate) joins: Joins,
    /// The ids of the forms it sent last.
    pub forms: Mutex<VecDeque<u32>>,
    log: Arc<GuestLog>,
    folder: Arc<Folder>,
    busy: Busy,
    /// The domain of its main instance: a shared guest's only one, a per-owner guest's global one.
    pub(crate) main: Arc<Domain>,
    /// What the ticks waited for it while it was busy outside of them.
    pub(crate) patience: Patience,
    /// The epoch since which it waits for its tasks to end before it is removed; 0: it does not.
    ending: AtomicU64,
    /// [`NO_PLAYER`] is among its flags.
    no_player: AtomicBool,
}

/// Whom the time counts for that the server's ticks wait for an entry ([`Limits::load`]): a
/// function other guests call must not stop its guest because they call it too often.
#[derive(Clone, Copy)]
pub enum Pays<'a> {
    /// The guest that runs.
    Itself,
    /// The guest whose own entry is around this one, and counts the time already.
    Around(&'a Guest),
    /// The guest that asked for this call before.
    Other(&'a Guest),
}

impl Pays<'_> {
    /// The child id of the guest that pays, when `guest` runs.
    pub fn child(self, guest: &Guest) -> PluginId {
        match self {
            Pays::Itself => guest.child(),
            Pays::Around(other) | Pays::Other(other) => other.child(),
        }
    }
}

/// Which deadlines an entry gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// `load`, `enable`, `disable` and the state over a reload.
    Lifecycle,
    /// On a world's thread.
    World,
    /// On the server's main thread.
    Global,
    /// On another thread, also in an event there whose context names the global owner.
    Background,
    /// After the last save of a stop, for at most so many milliseconds ([`crate::last_save`]).
    LastSave(u64),
}

impl Phase {
    /// The phase of a call into the instance of `key` that holds `hold`.
    pub fn of(layer: &crate::Layer, (key, hold): (OwnerKey, Hold), ctx: Ctx) -> Phase {
        if matches!(key, OwnerKey::World(_)) || matches!(hold, Hold::Owner(OwnerKey::World(_))) {
            Phase::World
        } else if hold != Hold::Apart && layer.owns(ctx) {
            Phase::Global
        } else {
            Phase::Background
        }
    }

    /// Whether the server's ticks wait for the entry.
    fn ticks(self) -> bool {
        matches!(self, Phase::World | Phase::Global)
    }

    /// The most milliseconds of an entry together with its calls into the server.
    fn total(self) -> u64 {
        match self {
            Phase::World | Phase::Global => 10_000,
            Phase::Background => 30_000,
            Phase::Lifecycle => 60_000,
            Phase::LastSave(ms) => ms,
        }
    }
}

/// How many milliseconds a guest may keep the server's ticks waiting beyond its share
/// ([`Limits::load`]): without a pause it reaches that after 30 seconds at a share of 50 %.
const BURST: f64 = 15_000.0;
/// How many epochs a guest's removal waits for its background task: the longest one takes.
const ENDING: u64 = 30_000 / crate::engine::EPOCH_MS;
/// How long a tick waits for a callback on another thread until that counts, in milliseconds.
pub const LONG_WAIT: u64 = 250;

/// The time a guest kept the server's ticks waiting beyond its share.
#[derive(Debug, Default)]
struct Busy {
    over: Mutex<Over>,
    /// How many of its instances run in a tick now, and since when: worlds that tick at the
    /// same time wait together.
    running: AtomicU32,
    since: AtomicU64,
}

#[derive(Debug, Default)]
struct Over {
    /// Milliseconds.
    level: f64,
    /// The epoch of the last change.
    at: u64,
    warned: bool,
}

/// What [`Busy::add`] finds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Fine,
    /// Half of [`BURST`], the first time.
    Warn,
    /// More than [`BURST`].
    Stop,
}

impl Busy {
    /// Adds `spent` epochs that ended at `now` for a guest with the share `load` in percent.
    fn add(&self, spent: u64, now: u64, load: u64) -> Verdict {
        if spent == 0 {
            return Verdict::Fine;
        }
        let mut over = self.over.lock().unwrap_or_else(PoisonError::into_inner);
        #[allow(clippy::cast_precision_loss, reason = "milliseconds of a server's run")]
        let (spent, passed, share) = (
            (spent * crate::engine::EPOCH_MS) as f64,
            (now.saturating_sub(over.at) * crate::engine::EPOCH_MS) as f64,
            load as f64 / 100.0,
        );
        over.level = (over.level - passed * share).max(0.0) + spent;
        over.at = now;
        if over.level > BURST {
            Verdict::Stop
        } else if over.level > BURST / 2.0 && !std::mem::replace(&mut over.warned, true) {
            Verdict::Warn
        } else {
            Verdict::Fine
        }
    }

    /// An instance starts in a tick.
    fn enter(&self, now: u64) {
        if self.running.fetch_add(1, Ordering::AcqRel) == 0 {
            self.since.store(now, Ordering::Release);
        }
    }

    /// An instance ends in a tick; the epochs the ticks waited once the last one ends.
    fn leave(&self, now: u64) -> u64 {
        let since = self.since.load(Ordering::Acquire);
        if self.running.fetch_sub(1, Ordering::AcqRel) == 1 {
            now.saturating_sub(since)
        } else {
            0
        }
    }
}

impl Guest {
    /// A guest of a compiled component (not instantiated yet).
    pub fn new(
        manifest: Manifest,
        file: PathBuf,
        sha256: String,
        lang: Vec<(String, Vec<u8>)>,
        access: Access,
        dir: &Path,
        pre: InstancePre<State>,
    ) -> Guest {
        let Access {
            granted,
            limits,
            closed,
            kept,
            knows_unjoined,
        } = access;
        let id = manifest.id.clone();
        let child = Arc::new(AtomicU32::new(0));
        let log = GuestLog::new(&id, Arc::clone(&child), limits.log_lines);
        let folder = Folder::new(&id, dir.join(&id), limits.storage, limits.files);
        Guest {
            id,
            manifest,
            file,
            sha256,
            granted,
            lang,
            limits,
            closed,
            kept,
            knows_unjoined,
            backlog: Backlog::default(),
            joins: Joins::default(),
            forms: Mutex::default(),
            log: Arc::new(log),
            folder: Arc::new(folder),
            busy: Busy::default(),
            main: Domain::of_guest(),
            patience: Patience::default(),
            ending: AtomicU64::new(0),
            no_player: AtomicBool::new(false),
            child,
            status: AtomicU8::new(Status::Loading as u8),
            stats: Stats::default(),
            info: Mutex::new(None),
            crash: Mutex::new(None),
            pre,
            slots: RwLock::new(Vec::new()),
            records: Mutex::new(Vec::new()),
            results: Mutex::new(None),
            warned: AtomicBool::new(false),
            told_refused: AtomicBool::new(false),
            told_late: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            lacking: Mutex::new(Vec::new()),
            shared: Mutex::default(),
            callbacks: AtomicUsize::new(0),
            freed: Freed::default(),
        }
    }

    /// Notes that it lacks a capability it used; whether that is new.
    pub fn lacks(&self, capability: &'static str) -> bool {
        let mut lacking = self.lacking.lock().unwrap_or_else(PoisonError::into_inner);
        let new = !lacking.contains(&capability);
        if new {
            lacking.push(capability);
        }
        new
    }

    /// Whether it takes the all-zero UUID for "no player".
    pub fn knows_no_player(&self) -> bool {
        self.no_player.load(Ordering::Acquire)
    }

    /// Marks it stopped; false when it was already.
    pub fn mark_stopped(&self) -> bool {
        let first = !self.stopped.swap(true, Ordering::AcqRel);
        self.main.look();
        first
    }

    /// Whether it takes calls of its functions from outside the ticks: not once it is going to be
    /// removed, so that their number never puts that off.
    pub fn takes_calls(&self) -> bool {
        self.runs() && !self.is_ending() && !self.stopped.load(Ordering::Acquire)
    }

    /// Fails when it crashed or is being removed: a call that waited for it, while that began, must
    /// neither run nor make a new instance.
    fn still_there(&self) -> Result<(), Fail> {
        let stopped = self.stopped.load(Ordering::Acquire);
        if !stopped && !matches!(self.status(), Status::Red | Status::Removed) {
            return Ok(());
        }
        Err(self.disabled())
    }

    /// The failure of a call that comes while it takes none. The server still calls a crashed
    /// guest whose events stay cancelled.
    pub fn disabled(&self) -> Fail {
        if self.guards() {
            Fail::skipped("the plugin is disabled")
        } else {
            Fail::new(status::DISABLED, "the plugin is disabled")
        }
    }

    /// Whether it keeps one instance per owner.
    pub fn per_owner(&self) -> bool {
        self.manifest.threading == Threading::PerOwner
    }

    /// Its child id.
    pub fn child(&self) -> PluginId {
        self.child.load(Ordering::Acquire)
    }

    /// Its state.
    pub fn status(&self) -> Status {
        Status::from_u8(self.status.load(Ordering::Acquire))
    }

    /// Sets its state.
    pub fn set_status(&self, s: Status) {
        self.status.store(s as u8, Ordering::Release);
    }

    /// The number of instances and the linear memory they use, in bytes.
    pub fn memory(&self) -> (usize, usize) {
        let slots = self.slots.read().unwrap_or_else(PoisonError::into_inner);
        let bytes = slots
            .iter()
            .filter_map(|(_, s)| s.store.try_lock().ok().map(|st| st.data().limits.memory))
            .sum();
        (slots.len(), bytes)
    }

    /// Records the result of a registration of the template instance.
    pub fn record(&self, r: Box<dyn Any + Send + Sync>) {
        self.records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(r);
    }

    /// The instance of `key`, if it has one.
    pub fn slot(&self, key: OwnerKey) -> Option<Arc<Slot>> {
        self.slots
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, s)| Arc::clone(s))
    }

    /// A new instance for `key`, with WASI, limits and the deadline callback.
    fn instantiate(self: &Arc<Self>, key: OwnerKey) -> Result<Slot, Fail> {
        let layer = crate::layer().ok_or_else(|| Fail::new(status::DISABLED, "no layer"))?;
        let child = self.child();
        let mut wasi = WasiCtxBuilder::new();
        wasi.stdout(crate::logpipe::LogPipe::new(
            Arc::clone(&self.log),
            log_level::INFO,
        ))
        .stderr(crate::logpipe::LogPipe::new(
            Arc::clone(&self.log),
            log_level::WARN,
        ));
        if self
            .granted
            .iter()
            .any(|c| c == soulshale_wasm_manifest::STORAGE)
        {
            let dir = layer.dir.join(&self.id);
            std::fs::create_dir_all(&dir)
                .map_err(|e| Fail::new(status::ERROR, format!("{}: {e}", dir.display())))?;
            wasi.preopened_dir(&dir, "/data", FsPerms::ReadWrite)
                .map_err(|e| Fail::new(status::ERROR, format!("{}: {e}", dir.display())))?;
        }
        let others = crate::others::open(&layer.dir, &self.granted, |why| {
            // Once, not for the instance of every world.
            if key == OwnerKey::Global {
                crate::native::warn(&format!(
                    "{} runs without a folder it may read: {why}",
                    self.id
                ));
            }
        });
        // Open files, streams and what a guest waits for: each file is one of the process's.
        let mut table = wasmtime_wasi::ResourceTable::new();
        table.set_max_capacity(MAX_RESOURCES);
        let state = State {
            id: self.id.clone(),
            child,
            guest: Arc::downgrade(self),
            log: Arc::clone(&self.log),
            folder: Arc::clone(&self.folder),
            others,
            owner: key,
            wasi: wasi.build(),
            table,
            timers: crate::wait::Timers::new(),
            limits: Limiter {
                max_memory: self.limits.memory,
                memory: 0,
            },
            frames: Vec::new(),
            outs: Vec::new(),
            handles: crate::handles::Handles::default(),
            chunks: std::collections::HashSet::new(),
            plain_templates: std::collections::HashSet::new(),
            buffers: std::collections::HashMap::new(),
            pack: Vec::new(),
            seq: 0,
            template: false,
            replay: None,
            replayed: std::collections::HashMap::new(),
            deadline: Deadline::default(),
            host_calls: 0,
        };
        let engine = crate::engine::engine().map_err(|e| Fail::new(status::ERROR, e))?;
        let mut store = Store::new(engine, state);
        store.limiter(|s| &mut s.limits);
        store.epoch_deadline_callback(deadline_reached);
        // Instantiating runs the component's start functions: guest code, under a deadline.
        self.arm_start(&mut store);
        let instance = self.pre.instantiate(&mut store);
        Self::disarm(&mut store);
        let instance =
            instance.map_err(|e| Fail::new(status::ERROR, format!("instantiating: {e:#}")))?;
        let exports = Exports::new(&mut store, &instance);
        let life = Lifecycle::new(&mut store, &instance);
        Ok(Slot {
            store: Mutex::new(store),
            exports,
            life,
        })
    }

    /// Arms the hard lifecycle deadline for guest code that runs outside an entry (the start
    /// functions of an instance and `info`): the deadline callback stops it at once.
    fn arm_start(&self, store: &mut Store<State>) {
        let hard = (self.limits.lifecycle.1 / crate::engine::EPOCH_MS).max(1);
        let end = crate::engine::epoch() + hard;
        store.data_mut().deadline = Deadline {
            at: end,
            rest: 0,
            soft: true,
            end,
            ..Deadline::default()
        };
        store.set_epoch_deadline(hard);
    }

    /// Ends [`Guest::arm_start`]: no deadline until the next entry sets its own.
    fn disarm(store: &mut Store<State>) {
        store.data_mut().deadline = Deadline::default();
        store.set_epoch_deadline(u64::MAX / 2);
    }

    /// Makes the template instance (the global owner's) and reads the guest's info.
    pub fn create(self: &Arc<Self>) -> Result<GuestInfo, Fail> {
        let slot = self.instantiate(OwnerKey::Global)?;
        let info = {
            let mut store = slot.store.lock().unwrap_or_else(PoisonError::into_inner);
            let f = slot
                .life
                .info
                .ok_or_else(|| Fail::missing("soulshale:guest/lifecycle"))?;
            let mut entry = Entry {
                store: &mut store,
                exports: &slot.exports,
                trapped: None,
            };
            self.arm_start(entry.store);
            let info = entry.call(&f, ());
            Self::disarm(entry.store);
            info?.0.ok_or_else(|| {
                Fail::invalid("the component exports no plugin (no `soulshale_plugin_abi`)")
            })?
        };
        if info.abi_minor > soulshale_abi::ABI_MINOR {
            return Err(Fail::new(
                status::UNSUPPORTED,
                format!(
                    "built for ABI {}.{}, this layer has {}.{}",
                    soulshale_abi::ABI_MAJOR,
                    info.abi_minor,
                    soulshale_abi::ABI_MAJOR,
                    soulshale_abi::ABI_MINOR
                ),
            ));
        }
        self.no_player
            .store(info.flags & NO_PLAYER != 0, Ordering::Release);
        *self.info.lock().unwrap_or_else(PoisonError::into_inner) = Some(info.clone());
        self.slots
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .push((OwnerKey::Global, Arc::new(slot)));
        Ok(info)
    }

    /// The server forgot its child: what it logs from now on goes under the layer's name.
    pub fn end_child(&self) {
        self.child.store(0, Ordering::Release);
    }

    /// Gives the guest its child id (after `create`).
    pub fn set_child(&self, child: PluginId) {
        self.child.store(child, Ordering::Release);
        for (_, slot) in self
            .slots
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            slot.store
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .data_mut()
                .child = child;
        }
    }

    /// The `owner` record of an instance's owner.
    fn owner_record(key: OwnerKey) -> crate::glue::Owner {
        let (kind, index) = match key {
            OwnerKey::World(i) => (owner::WORLD, i),
            OwnerKey::Global => (owner::GLOBAL, u32::MAX),
        };
        crate::glue::Owner {
            kind,
            world: crate::glue::WorldHandle {
                index,
                generation: if kind == owner::WORLD { 0 } else { u32::MAX },
            },
            pos: crate::glue::BlockPos { x: 0, y: 0, z: 0 },
            entity: crate::glue::Uuid { hi: 0, lo: 0 },
        }
    }

    /// Runs the template's `load` (registrations recorded for per-owner replays).
    pub fn load(self: &Arc<Self>) -> Result<(), Fail> {
        let owner = Self::owner_record(OwnerKey::Global);
        self.lifecycle(core::ptr::null_mut(), true, |e, life| {
            let f = life.load.ok_or_else(|| Fail::missing("load"))?;
            e.call(&f, (owner,))?.0.map_err(Fail::from)
        })
    }

    /// Runs the template's `enable` in `ctx`; the guest runs from then on.
    pub fn enable(self: &Arc<Self>, ctx: Ctx) -> Result<(), Fail> {
        let r = self.lifecycle(ctx, true, |e, life| {
            let f = life.enable.ok_or_else(|| Fail::missing("enable"))?;
            e.call(&f, ())?.0.map_err(Fail::from)
        });
        let records =
            std::mem::take(&mut *self.records.lock().unwrap_or_else(PoisonError::into_inner));
        *self.results.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(records));
        r
    }

    /// Runs the template's `disable` in `ctx`.
    pub fn disable(self: &Arc<Self>, ctx: Ctx) -> Result<(), Fail> {
        self.lifecycle(ctx, false, |e, life| {
            let f = life.disable.ok_or_else(|| Fail::missing("disable"))?;
            e.call(&f, ())?.0.map_err(Fail::from)
        })
    }

    /// The template's state for the next build (none when it keeps none).
    pub fn save_state(self: &Arc<Self>) -> Option<Vec<u8>> {
        let keeps = self
            .info
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|i| i.save_state);
        if !keeps {
            return None;
        }
        self.lifecycle_r(core::ptr::null_mut(), false, |e, life| {
            let f = life.save_state.ok_or_else(|| Fail::missing("save-state"))?;
            e.call(&f, ())?.0.map_err(Fail::from)
        })
        .map_err(|f| {
            crate::native::warn(&format!(
                "{}: its state is lost over the reload: {}",
                self.id, f.message
            ))
        })
        .ok()
    }

    /// Hands the state of the build before to the template (after `load`).
    pub fn restore_state(self: &Arc<Self>, state: Vec<u8>) {
        let takes = self
            .info
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|i| i.restore_state);
        if !takes {
            return;
        }
        let r = self.lifecycle(core::ptr::null_mut(), false, |e, life| {
            let f = life
                .restore_state
                .ok_or_else(|| Fail::missing("restore-state"))?;
            e.call(&f, (state,))?.0.map_err(Fail::from)
        });
        if let Err(f) = r {
            crate::native::warn(&format!(
                "{}: it did not take over its state: {}",
                self.id, f.message
            ));
        }
    }

    /// A lifecycle call into the template instance, on the global owner's domain.
    fn lifecycle(
        self: &Arc<Self>,
        ctx: Ctx,
        template: bool,
        f: impl FnOnce(&mut Entry<'_>, &Lifecycle) -> Result<(), Fail>,
    ) -> Result<(), Fail> {
        self.lifecycle_r(ctx, template, f)
    }

    fn lifecycle_r<R>(
        self: &Arc<Self>,
        ctx: Ctx,
        template: bool,
        f: impl FnOnce(&mut Entry<'_>, &Lifecycle) -> Result<R, Fail>,
    ) -> Result<R, Fail> {
        let layer = crate::layer().ok_or_else(|| Fail::new(status::DISABLED, "no layer"))?;
        let slot = self
            .slot(OwnerKey::Global)
            .ok_or_else(|| Fail::new(status::DISABLED, "the plugin has no instance"))?;
        let hold = layer.hold_now(ctx);
        let who = (hold, self.child(), Late::Waits);
        let _held = enter::domains(layer, self, who, &mut Wait::new(ctx))
            .map_err(|why| enter::refused(self, why))?;
        let mut store = slot.store.lock().unwrap_or_else(PoisonError::into_inner);
        store.data_mut().template = template && self.per_owner();
        let r = self.run(
            &mut store,
            &slot,
            ctx,
            (Phase::Lifecycle, Pays::Itself),
            |e| f(e, &slot.life),
        );
        store.data_mut().template = false;
        self.free_data(&mut store, &slot, OwnerKey::Global, Phase::Lifecycle);
        r
    }

    /// The instance of `key`, made (and its `load` and `enable` replayed) the first time.
    fn slot_for(self: &Arc<Self>, key: OwnerKey, ctx: Ctx) -> Result<Arc<Slot>, Fail> {
        if let Some(s) = self.slot(key) {
            return Ok(s);
        }
        // Its status changes before `drop_instances` takes the instances, so a call that finds
        // none for that reason sees it.
        self.still_there()?;
        let results = self
            .results
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or_else(|| Fail::new(status::WRONG_PHASE, "the plugin is not enabled yet"))?;
        let slot = self.instantiate(key).inspect_err(|f| {
            self.trap(
                &format!("its instance for {key:?} did not start: {}", f.message),
                false,
            );
        })?;
        {
            let mut store = slot.store.lock().unwrap_or_else(PoisonError::into_inner);
            store.data_mut().replay = Some(Replay {
                results,
                users: std::collections::HashMap::new(),
            });
            let owner = Self::owner_record(key);
            let r = self.run(
                &mut store,
                &slot,
                core::ptr::null_mut(),
                (Phase::Lifecycle, Pays::Itself),
                |e| {
                    let f = slot.life.load.ok_or_else(|| Fail::missing("load"))?;
                    e.call(&f, (owner,))?.0.map_err(Fail::from)
                },
            );
            let r = r.and_then(|()| {
                self.run(
                    &mut store,
                    &slot,
                    ctx,
                    (Phase::Lifecycle, Pays::Itself),
                    |e| {
                        let f = slot.life.enable.ok_or_else(|| Fail::missing("enable"))?;
                        e.call(&f, ())?.0.map_err(Fail::from)
                    },
                )
            });
            let state = store.data_mut();
            state.replayed = state.replay.take().map(|r| r.users).unwrap_or_default();
            if let Err(f) = r {
                self.trap(
                    &format!("its instance for {key:?} did not start: {}", f.message),
                    false,
                );
                return Err(f);
            }
        }
        let slot = Arc::new(slot);
        {
            let mut slots = self.slots.write().unwrap_or_else(PoisonError::into_inner);
            // Its status changes before `drop_instances` takes the instances.
            if !matches!(self.status(), Status::Red | Status::Removed) {
                slots.push((key, Arc::clone(&slot)));
                return Ok(slot);
            }
        }
        if let Some(layer) = crate::layer() {
            self.release_held(layer, &slot);
        }
        Err(Fail::new(status::DISABLED, "the plugin is being removed"))
    }

    /// The owner whose instance runs a call that holds `hold`.
    pub fn key(&self, hold: Hold) -> OwnerKey {
        match hold {
            Hold::Owner(k) if self.per_owner() => k,
            _ => OwnerKey::Global,
        }
    }

    /// Whether the instance for `key` runs now.
    pub fn is_running(&self, key: OwnerKey) -> bool {
        self.slot(key)
            .is_some_and(|s| matches!(s.store.try_lock(), Err(TryLockError::WouldBlock)))
    }

    /// Runs a callback of a registration in the instance it belongs to, with its deadline; the
    /// thread holds its domains ([`enter::domains`]).
    pub fn call<R>(
        self: &Arc<Self>,
        layer: &crate::Layer,
        cb: &Callback,
        field: usize,
        (ctx, hold, pays): (Ctx, Hold, Pays<'_>),
        f: impl FnOnce(&mut Entry<'_>, u32, u64) -> Result<R, Fail>,
    ) -> Result<R, Fail> {
        let key = self.key(hold);
        if let Bound::Instance(k) = cb.bound
            && k != key
        {
            self.stats.other_owner.fetch_add(1, Ordering::Relaxed);
            return Err(Fail::skipped(
                "it belongs to the plugin's instance of another world",
            ));
        }
        let slot = self.slot_for(key, ctx)?;
        let mut store = match slot.store.try_lock() {
            Ok(store) => store,
            Err(TryLockError::WouldBlock) => {
                self.stats.reentry.fetch_add(1, Ordering::Relaxed);
                return Err(Fail::skipped(
                    "the plugin is busy with the call this one comes from",
                ));
            }
            Err(TryLockError::Poisoned(_)) => {
                let why = "the layer failed in one of its calls (see above)";
                self.trap(why, self.status() == Status::Loading);
                return Err(Fail::new(status::PANICKED, why));
            }
        };
        self.still_there()?;
        let (index, user) = match cb.bound {
            Bound::Template(seq) if key != OwnerKey::Global => {
                match store.data().replayed.get(&seq) {
                    Some((fns, user)) => (fns.get(field).copied().unwrap_or(0), *user),
                    None => (0, 0),
                }
            }
            _ => (cb.fns.get(field).copied().unwrap_or(0), cb.user),
        };
        if index == 0 {
            return Err(Fail::skipped(
                "this instance of the plugin did not register it",
            ));
        }
        let phase = Phase::of(layer, (key, hold), ctx);
        let r = self.run(&mut store, &slot, ctx, (phase, pays), |e| f(e, index, user));
        self.free_data(&mut store, &slot, key, phase);
        r
    }

    /// Runs one entry in an instance: its frame, its deadline, its statistics, and the guest
    /// turns red when it trapped.
    pub fn run<R>(
        &self,
        store: &mut Store<State>,
        slot: &Slot,
        ctx: Ctx,
        (phase, pays): (Phase, Pays<'_>),
        f: impl FnOnce(&mut Entry<'_>) -> Result<R, Fail>,
    ) -> Result<R, Fail> {
        let (soft, hard) = match phase {
            Phase::World => self.limits.tick,
            Phase::Global => self.limits.global,
            Phase::Lifecycle | Phase::Background => self.limits.lifecycle,
            Phase::LastSave(ms) => (ms, ms),
        };
        let now = crate::engine::epoch();
        let soft = soft.max(1) / crate::engine::EPOCH_MS;
        let hard = hard.max(soft) / crate::engine::EPOCH_MS;
        let calls_before = {
            let s = store.data_mut();
            s.frames.push(Frame {
                ctx: Raw(ctx.cast_const().cast()),
                outs: s.outs.len(),
                event: crate::rt::NO_RECORD,
                params: [crate::rt::NO_RECORD; 2],
                packet: Raw(core::ptr::null()),
            });
            s.handles.push_frame();
            s.deadline = Deadline {
                at: now + soft,
                rest: hard.saturating_sub(soft).max(1),
                soft: false,
                end: now + phase.total() / crate::engine::EPOCH_MS,
                ..Deadline::default()
            };
            s.host_calls
        };
        store.set_epoch_deadline(soft.max(1));
        let together = phase.ticks() && self.per_owner() && matches!(pays, Pays::Itself);
        if together {
            self.busy.enter(now);
        }
        // Clocks cost as much as a small call: every 16th call is timed and counts 16 times.
        let calls = self.stats.calls.fetch_add(1, Ordering::Relaxed);
        let started = calls.is_multiple_of(SAMPLE).then(Instant::now);
        let mut entry = Entry {
            store,
            exports: &slot.exports,
            trapped: None,
        };
        let r = f(&mut entry);
        let mut trapped = entry.trapped.take();
        let ended = crate::engine::epoch();
        let waited = if together {
            self.busy.leave(ended)
        } else if phase.ticks() {
            ended.saturating_sub(now)
        } else {
            0
        };
        let too_long = match pays {
            Pays::Itself => self.waited_for(waited, ended),
            Pays::Around(_) => None,
            Pays::Other(other) => {
                other.kept_waiting(waited, ended);
                None
            }
        };
        trapped = trapped.or(too_long);
        let s = store.data_mut();
        if let Some(frame) = s.frames.pop() {
            s.outs.truncate(frame.outs);
        }
        s.handles.pop_frame();
        s.buffers.clear();
        let soft_hit = s.deadline.soft;
        let calls = s.host_calls - calls_before;
        store.set_epoch_deadline(u64::MAX / 2);
        if let Some(started) = started {
            let ns = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
            self.stats
                .time_ns
                .fetch_add(ns.saturating_mul(SAMPLE), Ordering::Relaxed);
        }
        self.stats.host_calls.fetch_add(calls, Ordering::Relaxed);
        if soft_hit {
            self.stats.soft.fetch_add(1, Ordering::Relaxed);
            if !self.warned.swap(true, Ordering::Relaxed) {
                crate::native::warn(&format!(
                    "{} ran longer than its soft deadline of {} ms (warned once)",
                    self.id,
                    soft * crate::engine::EPOCH_MS
                ));
            }
        }
        if let Some(message) = trapped {
            self.trap(&message, self.status() == Status::Loading);
        }
        r
    }

    /// Says once that an event of `kind` was cancelled because the guest could not decide it.
    pub fn tell_refused(&self, kind: u32) {
        if self.told_refused.swap(true, Ordering::Relaxed) {
            return;
        }
        crate::native::warn(&format!(
            "{}: {} was cancelled: it was fired by what the plugin waits for in another event, so \
             the plugin could not decide it (said once)",
            self.id,
            crate::guard::event_name(kind)
        ));
    }

    /// Says once what it missed because a background task kept it busy for longer than ticks wait.
    pub fn tell_late(&self, what: &str) {
        if self.told_late.swap(true, Ordering::Relaxed) {
            return;
        }
        crate::native::warn(&format!(
            "{}: a background task keeps it busy, so {what}. While the task runs, nothing else in \
             the plugin can; its author should let the task return instead of waiting in it (said \
             once)",
            self.id
        ));
    }

    /// Lets it start no background task and no function for a thread outside the ticks any more,
    /// since it is going to be removed; whether it still runs outside the ticks. After the longest
    /// time such a call may take it no longer counts.
    pub fn end_tasks(&self) -> bool {
        let now = crate::engine::epoch().max(1);
        let since = match self
            .ending
            .compare_exchange(0, now, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => {
                self.main.look();
                now
            }
            Err(since) => since,
        };
        self.main.is_others() && now.saturating_sub(since) <= ENDING
    }

    /// Whether [`Guest::end_tasks`] was called, not too long ago.
    pub fn is_ending(&self) -> bool {
        let since = self.ending.load(Ordering::Relaxed);
        since != 0 && crate::engine::epoch().saturating_sub(since) <= ENDING
    }

    /// Counts `spent` epochs the server's ticks waited for it up to `now`; why it has to stop
    /// when that was too much.
    fn waited_for(&self, spent: u64, now: u64) -> Option<String> {
        let load = self.limits.load;
        match self.busy.add(spent, now, load) {
            Verdict::Fine => None,
            Verdict::Warn => {
                crate::native::warn(&format!(
                    "{id} keeps the server's ticks waiting for more than {load} % of the time and \
                     is stopped if it goes on (`load` under [limits.{id}] in permissions.toml \
                     allows more)",
                    id = self.id
                ));
                None
            }
            Verdict::Stop => Some(format!(
                "{id} kept the server's ticks waiting for more than {load} % of the time over \
                 long (`load` under [limits.{id}] in permissions.toml allows more)",
                id = self.id
            )),
        }
    }

    /// Counts `spent` epochs a tick waited for a callback of it on another thread.
    pub fn kept_waiting(&self, spent: u64, now: u64) {
        if let Some(why) = self.waited_for(spent, now) {
            self.trap(&why, false);
        }
    }

    /// Whether the server goes on calling it after a crash, for the events that are cancelled
    /// until it runs again.
    pub fn guards(&self) -> bool {
        !self.closed.is_empty() && self.status() == Status::Red
    }

    /// The guest crashed: it is disabled at once and removed in the next global phase.
    pub fn trap(&self, message: &str, starting: bool) {
        let mut crash = self.crash.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(self.status(), Status::Red | Status::Removed) {
            return;
        }
        self.set_status(Status::Red);
        let message = crate::clean::text(message, MAX_CRASH);
        *crash = Some(message.clone());
        drop(crash);
        crate::native::error(&format!(
            "{} crashed and is disabled (`/wasm reload {}` starts it again): {message}",
            self.id, self.id
        ));
        if let Some(layer) = crate::layer() {
            layer.child_state(self.child(), crate::CHILD_CRASHED);
            if starting || !self.guards() {
                layer.child_state(self.child(), soulshale_abi::hosting::child_state::DISABLED);
            }
            if starting {
                layer.crashed_at_start(&self.id);
            }
            layer.defer(crate::Action::Teardown(self.id.clone()));
        }
    }

    /// Notes a form it sent.
    pub fn sent_form(&self, form: u32) {
        let mut forms = self.forms.lock().unwrap_or_else(PoisonError::into_inner);
        if forms.len() >= quota::MAX_FORMS {
            forms.pop_front();
        }
        forms.push_back(form);
    }

    /// Whether it sent the form.
    pub fn has_form(&self, form: u32) -> bool {
        let forms = self.forms.lock().unwrap_or_else(PoisonError::into_inner);
        forms.contains(&form)
    }

    /// Removes every instance: releases what the guest still holds (item stacks logged).
    /// Waits for calls that run; `ctx` is the context of the removing callback.
    pub fn drop_instances(&self, ctx: Ctx) {
        self.end_freed();
        self.drop_backlog();
        let slots =
            std::mem::take(&mut *self.slots.write().unwrap_or_else(PoisonError::into_inner));
        self.release_all(&slots, ctx);
    }

    /// [`Guest::drop_instances`] for a guest that hears of the last save: its instances stay until
    /// then.
    pub fn rest(&self, ctx: Ctx) {
        self.end_freed();
        self.drop_backlog();
        let slots = self.slots.read().unwrap_or_else(PoisonError::into_inner);
        let slots: Vec<_> = slots.iter().map(|(k, s)| (*k, Arc::clone(s))).collect();
        self.release_all(&slots, ctx);
    }

    /// Releases what instances still hold, once their calls ended, and what `load` recorded.
    fn release_all(&self, slots: &[(OwnerKey, Arc<Slot>)], ctx: Ctx) {
        let Some(layer) = crate::layer() else {
            return;
        };
        for (key, slot) in slots {
            let key = *key;
            let domain = match key {
                OwnerKey::World(_) => layer.domains.owner(key),
                OwnerKey::Global => Arc::clone(&self.main),
            };
            let Ok(_held) = domain.lock(&mut Wait::new(ctx)) else {
                // Its call waits for this thread; the instance goes when the call ends.
                crate::native::warn(&format!(
                    "{}: it still runs while it is removed; what it holds is not released",
                    self.id
                ));
                continue;
            };
            self.release_held(layer, slot);
        }
        self.records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        *self.results.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Releases what an instance still holds.
    fn release_held(&self, layer: &crate::Layer, slot: &Slot) {
        let mut store = slot.store.lock().unwrap_or_else(PoisonError::into_inner);
        let owned = store.data_mut().handles.take_owned();
        store.data_mut().buffers.clear();
        for (kind, host) in owned {
            layer.release(self, kind, host);
        }
    }

    /// How many handles the guest holds now; those of an instance that runs do not count.
    pub fn handles(&self) -> usize {
        let main = self.main.try_lock();
        self.slots
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(key, _)| *key != OwnerKey::Global || main.is_some())
            .filter_map(|(_, s)| s.store.try_lock().ok().map(|st| st.data().handles.len()))
            .sum()
    }
}

/// The error of a guest stopped at its hard deadline.
pub fn past_deadline(id: &str) -> wasmtime::Error {
    wasmtime::Error::msg(format!("{id} ran longer than its hard deadline"))
}

/// The epoch deadline was reached: the soft one warns (and the entry goes on to the hard
/// one), the hard one traps.
fn deadline_reached(
    mut store: wasmtime::StoreHookState<'_, State>,
) -> wasmtime::Result<UpdateDeadline> {
    let s = store.data_mut();
    let now = crate::engine::epoch();
    let next = if s.deadline.soft {
        s.deadline.stalled(crate::engine::thread_time(), now)
    } else {
        Some(s.deadline.warned(crate::engine::thread_time(), now))
    };
    next.map(UpdateDeadline::Continue)
        .ok_or_else(|| past_deadline(&s.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tick at which a guest that takes `ms` of every 50 ms is stopped, within an hour.
    fn stopped(ms: u64, load: u64) -> Option<u64> {
        let busy = Busy::default();
        let mut warned = false;
        (1..=72_000).find(|tick| {
            let verdict = busy.add(ms, tick * 50, load);
            assert!(verdict != Verdict::Warn || !std::mem::replace(&mut warned, true));
            verdict == Verdict::Stop
        })
    }

    #[test]
    fn a_guest_stays_within_its_share_over_long() {
        // All of the time: after half a minute; a bit more than its share: later.
        assert!(stopped(50, 50).is_some_and(|t| (580..=620).contains(&t)));
        assert!(stopped(30, 50).is_some_and(|t| t > 1200));
        // Its share, for any time.
        assert_eq!(stopped(25, 50), None);
        assert_eq!(stopped(50, 100), None);
        assert_eq!(stopped(1, 1).map(|t| t > 1200), Some(true));
    }

    #[test]
    fn worlds_that_tick_together_wait_together() {
        let busy = Busy::default();
        busy.enter(100);
        busy.enter(110);
        assert_eq!(busy.leave(130), 0);
        assert_eq!(busy.leave(140), 40);
        busy.enter(200);
        assert_eq!(busy.leave(205), 5);
    }
}
