//! A loaded guest: its compiled component, its instances (one, or one per owner), its state
//! and statistics, and every entry into it — callbacks from the host and the lifecycle.

use std::any::Any;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Instant;

use soulshale_abi::{Ctx, PluginId, log_level, owner, status};
use soulshale_wasm_manifest::{Manifest, Threading};
use wasmtime::component::{ComponentNamedList, ComponentType, InstancePre, Lift, Lower, TypedFunc};
use wasmtime::{Store, UpdateDeadline};
use wasmtime_wasi::{FsPerms, WasiCtxBuilder};

use crate::domain::{Domain, Guard, Held, Hold, OwnerKey};
use crate::glue::{Error, Exports};
use crate::quota;
use crate::rt::{Callback, Cx, Fail};
use crate::state::{Deadline, Frame, Limiter, Raw, Replay, State};

/// Every how many calls a guest's callback time is measured.
const SAMPLE: u64 = 16;

/// The most open files and streams of an instance.
const MAX_RESOURCES: usize = 1024;

/// Which instance a callback belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    store: Mutex<Store<State>>,
    exports: Exports,
    life: Lifecycle,
    busy: Busy,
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

    /// The failure of a callback that answered `code`, with the reason the guest gives.
    pub fn failed(&mut self, code: i32) -> Fail {
        let message = match self.exports.last_error {
            Some(f) => self.call(&f, ()).map_or_else(|f| f.message, |(m,)| m),
            None => format!("status {code}"),
        };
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
    stopped: AtomicBool,
    /// The capabilities the console already said it lacks.
    lacking: Mutex<Vec<&'static str>>,
    /// The callbacks the host keeps without dropping them ([`Cx::kept_callback`](crate::rt::Cx::kept_callback)), as addresses.
    kept: Mutex<Vec<usize>>,
    /// How many callbacks it has registered.
    pub callbacks: AtomicUsize,
}

/// Which deadlines an entry gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// `load`, `enable`, `disable` and the state over a reload.
    Lifecycle,
    /// On a world's thread.
    World,
    /// On the server's main thread.
    Global,
    /// On another thread.
    Background,
}

impl Phase {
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
        }
    }
}

/// How long a guest may keep ticks waiting, in milliseconds: [`BUSY`] in each [`WINDOW`].
const WINDOW: u64 = 30_000;
const BUSY: u64 = 27_000;
/// How long a tick waits for a callback on another thread until that counts, in milliseconds.
const LONG_WAIT: u64 = 250;

/// The time an instance kept ticks waiting.
#[derive(Debug, Default)]
struct Busy {
    /// The epoch at which the window started.
    start: AtomicU64,
    /// The epochs in it.
    used: AtomicU64,
}

impl Busy {
    /// Adds `spent` epochs that ended at `now`; whether that is too much.
    fn add(&self, spent: u64, now: u64) -> bool {
        if spent == 0 {
            return false;
        }
        let start = self.start.load(Ordering::Relaxed);
        if now.saturating_sub(start) * crate::engine::EPOCH_MS >= WINDOW {
            self.start
                .store(now.saturating_sub(spent), Ordering::Relaxed);
            self.used.store(spent, Ordering::Relaxed);
        } else {
            self.used.fetch_add(spent, Ordering::Relaxed);
        }
        self.used.load(Ordering::Relaxed) * crate::engine::EPOCH_MS > BUSY
    }
}

impl Guest {
    /// A guest of a compiled component (not instantiated yet).
    pub fn new(
        manifest: Manifest,
        file: PathBuf,
        sha256: String,
        granted: Vec<String>,
        lang: Vec<(String, Vec<u8>)>,
        limits: Limits,
        pre: InstancePre<State>,
    ) -> Guest {
        Guest {
            id: manifest.id.clone(),
            manifest,
            file,
            sha256,
            granted,
            lang,
            limits,
            child: Arc::new(AtomicU32::new(0)),
            status: AtomicU8::new(Status::Loading as u8),
            stats: Stats::default(),
            info: Mutex::new(None),
            crash: Mutex::new(None),
            pre,
            slots: RwLock::new(Vec::new()),
            records: Mutex::new(Vec::new()),
            results: Mutex::new(None),
            warned: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            lacking: Mutex::new(Vec::new()),
            kept: Mutex::new(Vec::new()),
            callbacks: AtomicUsize::new(0),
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

    /// The kept callback of `fns`, `user` and `bound`, made on first use.
    pub fn kept_callback(
        self: &Arc<Self>,
        fns: &[u32],
        user: u64,
        bound: Bound,
    ) -> Result<*mut core::ffi::c_void, Fail> {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let found = kept.iter().copied().find(|&b| {
            // SAFETY: made below and freed only by `free_kept`, which empties the list.
            let cb = unsafe { &*(b as *const crate::rt::Callback) };
            cb.fns == fns && cb.user == user && cb.bound == bound
        });
        if let Some(b) = found {
            return Ok(b as *mut core::ffi::c_void);
        }
        if kept.len() >= quota::MAX_KEPT {
            return Err(quota::limit(format!(
                "this plugin set {} different chat renderers, its limit",
                quota::MAX_KEPT
            )));
        }
        let callback = Callback::new(Arc::clone(self), fns, user, None, bound)?;
        let b = Box::into_raw(Box::new(callback));
        kept.push(b as usize);
        Ok(b.cast())
    }

    /// Frees the kept callbacks, once the host calls none of them any more (its child is
    /// removed).
    pub fn free_kept(&self) {
        let kept = std::mem::take(&mut *self.kept.lock().unwrap_or_else(PoisonError::into_inner));
        for b in kept {
            // SAFETY: made by `kept_callback`; the host no longer has it.
            drop(unsafe { Box::from_raw(b as *mut crate::rt::Callback) });
        }
    }

    /// Marks it stopped; false when it was already.
    pub fn mark_stopped(&self) -> bool {
        !self.stopped.swap(true, Ordering::AcqRel)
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

    fn slot(&self, key: OwnerKey) -> Option<Arc<Slot>> {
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
            Arc::clone(&self.child),
            log_level::INFO,
        ))
        .stderr(crate::logpipe::LogPipe::new(
            Arc::clone(&self.child),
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
        // Open files, streams and what a guest waits for: each file is one of the process's.
        let mut table = wasmtime_wasi::ResourceTable::new();
        table.set_max_capacity(MAX_RESOURCES);
        let state = State {
            id: self.id.clone(),
            child,
            guest: Arc::downgrade(self),
            owner: key,
            wasi: wasi.build(),
            table,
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
            busy: Busy::default(),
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
        *self.info.lock().unwrap_or_else(PoisonError::into_inner) = Some(info.clone());
        self.slots
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .push((OwnerKey::Global, Arc::new(slot)));
        Ok(info)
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
        let _held = enter_domains(layer, self, ctx);
        let mut store = slot.store.lock().unwrap_or_else(PoisonError::into_inner);
        store.data_mut().template = template && self.per_owner();
        let r = self.run(&mut store, &slot, ctx, Phase::Lifecycle, |e| {
            f(e, &slot.life)
        });
        store.data_mut().template = false;
        r
    }

    /// The instance of `key`, made (and its `load` and `enable` replayed) the first time.
    fn slot_for(self: &Arc<Self>, key: OwnerKey, ctx: Ctx) -> Result<Arc<Slot>, Fail> {
        if let Some(s) = self.slot(key) {
            return Ok(s);
        }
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
                Phase::Lifecycle,
                |e| {
                    let f = slot.life.load.ok_or_else(|| Fail::missing("load"))?;
                    e.call(&f, (owner,))?.0.map_err(Fail::from)
                },
            );
            let r = r.and_then(|()| {
                self.run(&mut store, &slot, ctx, Phase::Lifecycle, |e| {
                    let f = slot.life.enable.ok_or_else(|| Fail::missing("enable"))?;
                    e.call(&f, ())?.0.map_err(Fail::from)
                })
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
        self.slots
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .push((key, Arc::clone(&slot)));
        Ok(slot)
    }

    /// Runs a callback of a registration: in the instance it belongs to, on the domains of
    /// its owner, with its deadline.
    pub fn enter<R>(
        self: &Arc<Self>,
        cb: &Callback,
        field: usize,
        ctx: Ctx,
        f: impl FnOnce(&mut Entry<'_>, u32, u64) -> Result<R, Fail>,
    ) -> Result<R, Fail> {
        if !matches!(self.status(), Status::Loading | Status::Enabled) {
            return Err(Fail::new(status::DISABLED, "the plugin is disabled"));
        }
        let layer = crate::layer().ok_or_else(|| Fail::new(status::DISABLED, "no layer"))?;
        let (held, hold) = enter_domains(layer, self, ctx);
        let key = match hold {
            Hold::Owner(k) if self.per_owner() => k,
            _ => OwnerKey::Global,
        };
        if let Bound::Instance(k) = cb.bound
            && k != key
        {
            self.stats.other_owner.fetch_add(1, Ordering::Relaxed);
            return Err(Fail::new(
                status::OK,
                "a callback of another owner's instance",
            ));
        }
        let slot = self.slot_for(key, ctx)?;
        let Ok(mut store) = slot.store.try_lock() else {
            self.stats.reentry.fetch_add(1, Ordering::Relaxed);
            return Err(Fail::new(
                status::OK,
                "the plugin is running already on this thread",
            ));
        };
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
            return Err(Fail::new(status::OK, "no function of this instance"));
        }
        let phase = if matches!(key, OwnerKey::World(_))
            || matches!(hold, Hold::Owner(OwnerKey::World(_)))
        {
            Phase::World
        } else if layer.owns(ctx) {
            Phase::Global
        } else {
            Phase::Background
        };
        let r = self.run(&mut store, &slot, ctx, phase, |e| f(e, index, user));
        drop(store);
        drop(held);
        r
    }

    /// Runs one entry in an instance: its frame, its deadline, its statistics, and the guest
    /// turns red when it trapped.
    fn run<R>(
        &self,
        store: &mut Store<State>,
        slot: &Slot,
        ctx: Ctx,
        phase: Phase,
        f: impl FnOnce(&mut Entry<'_>) -> Result<R, Fail>,
    ) -> Result<R, Fail> {
        let (soft, hard) = match phase {
            Phase::World => self.limits.tick,
            Phase::Global => self.limits.global,
            Phase::Lifecycle | Phase::Background => self.limits.lifecycle,
        };
        let now = crate::engine::epoch();
        let soft = soft.max(1) / crate::engine::EPOCH_MS;
        let hard = hard.max(soft) / crate::engine::EPOCH_MS;
        let calls_before = {
            let s = store.data_mut();
            s.frames.push(Frame {
                ctx: Raw(ctx.cast_const().cast()),
                outs: s.outs.len(),
                event: (Raw(core::ptr::null()), u32::MAX),
            });
            s.handles.push_frame();
            s.deadline = Deadline {
                at: now + soft,
                rest: hard.saturating_sub(soft).max(1),
                soft: false,
                end: now + phase.total() / crate::engine::EPOCH_MS,
            };
            s.host_calls
        };
        store.set_epoch_deadline(soft.max(1));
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
        if phase.ticks() && slot.busy.add(ended.saturating_sub(now), ended) {
            trapped = trapped.or_else(|| Some(self.too_busy()));
        }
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

    fn too_busy(&self) -> String {
        format!(
            "{} kept the server's ticks waiting for more than {} of {} seconds",
            self.id,
            BUSY / 1000,
            WINDOW / 1000
        )
    }

    /// Counts `spent` epochs a tick waited for a callback of it on another thread.
    pub fn kept_waiting(&self, spent: u64, now: u64) {
        let slot = self.slot(OwnerKey::Global);
        if slot.is_some_and(|s| s.busy.add(spent, now)) {
            self.trap(&self.too_busy(), false);
        }
    }

    /// The guest crashed: it is disabled at once and removed in the next global phase.
    pub fn trap(&self, message: &str, starting: bool) {
        if matches!(self.status(), Status::Red | Status::Removed) {
            return;
        }
        self.set_status(Status::Red);
        *self.crash.lock().unwrap_or_else(PoisonError::into_inner) = Some(message.to_owned());
        crate::native::error(&format!(
            "{} crashed and is disabled (`/wasm reload {}` starts it again): {message}",
            self.id, self.id
        ));
        if let Some(layer) = crate::layer() {
            layer.child_state(self.child(), soulshale_abi::hosting::child_state::DISABLED);
            if starting {
                layer.crashed_at_start(&self.id);
            }
            layer.defer(crate::Action::Teardown(self.id.clone()));
        }
    }

    /// Removes every instance: releases what the guest still holds (item stacks logged).
    /// Waits for calls that run.
    pub fn drop_instances(&self) {
        let slots =
            std::mem::take(&mut *self.slots.write().unwrap_or_else(PoisonError::into_inner));
        let Some(layer) = crate::layer() else {
            return;
        };
        for (_, slot) in slots {
            let mut store = slot.store.lock().unwrap_or_else(PoisonError::into_inner);
            let owned = store.data_mut().handles.take_owned();
            store.data_mut().buffers.clear();
            for (kind, host) in owned {
                layer.release(self, kind, host);
            }
        }
        self.records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        *self.results.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// How many handles the guest holds now.
    pub fn handles(&self) -> usize {
        self.slots
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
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
    if s.deadline.soft {
        return Err(past_deadline(&s.id));
    }
    let now = crate::engine::epoch();
    s.deadline.soft = true;
    s.deadline.at = (now + s.deadline.rest).min(s.deadline.end);
    Ok(UpdateDeadline::Continue(
        s.deadline.at.saturating_sub(now).max(1),
    ))
}

/// The domains of an entry, released on drop.
struct Domains {
    _shared: Option<Shared>,
    _owner: Option<Held>,
}

/// The shared domain, held by one guest.
struct Shared {
    domain: Arc<Domain>,
    /// The guest that holds it around this one (its child id).
    outer: u32,
    _guard: Guard,
}

impl Drop for Shared {
    fn drop(&mut self) {
        self.domain.holder.store(self.outer, Ordering::Relaxed);
    }
}

impl Shared {
    /// Takes the shared domain for `guest`. The guest a tick (`ticks`) waits for longer than
    /// [`LONG_WAIT`] has kept it waiting.
    fn take(layer: &crate::Layer, guest: &Guest, ticks: bool) -> Shared {
        let domain = Arc::clone(&layer.domains.shared);
        let before = crate::engine::epoch();
        let holder = domain.holder.load(Ordering::Relaxed);
        let guard = domain.lock();
        let now = crate::engine::epoch();
        let waited = now.saturating_sub(before);
        if ticks && waited * crate::engine::EPOCH_MS >= LONG_WAIT && holder != 0 {
            layer.kept_waiting(holder, waited, now);
        }
        let outer = domain.holder.swap(guest.child(), Ordering::Relaxed);
        Shared {
            domain,
            outer,
            _guard: guard,
        }
    }
}

/// Takes the domains of an entry: the owner's on the outermost entry of the thread (from the
/// context's owner), then the shared one for shared guests. Returns what it holds and the
/// thread's hold.
fn enter_domains(layer: &crate::Layer, guest: &Guest, ctx: Ctx) -> (Domains, Hold) {
    let (owner, hold) = match crate::domain::current() {
        Some(h) => (None, h),
        None => {
            let hold = layer.hold_of(ctx);
            (Some(layer.domains.enter(hold)), hold)
        }
    };
    let shared = (!guest.per_owner()).then(|| {
        let ticks = matches!(hold, Hold::Owner(OwnerKey::World(_))) || layer.owns(ctx);
        Shared::take(layer, guest, ticks)
    });
    let held = Domains {
        _shared: shared,
        _owner: owner,
    };
    (held, hold)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_short_entries_count_together() {
        // 46 of every 50 ms, without end: too much before the first window is over.
        let busy = Busy::default();
        let stopped = (1..=600).find(|tick| busy.add(46, tick * 50));
        assert!(stopped.is_some_and(|t| t > 500), "{stopped:?}");
        // 40 of every 50 ms is allowed, over any time.
        let busy = Busy::default();
        assert!((1..=6000).all(|tick| !busy.add(40, tick * 50)));
    }
}
