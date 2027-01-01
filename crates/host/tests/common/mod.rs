//! A fake host for the layer's tests: the generated stub tables (every function answers
//! `NOT_FOUND`), with real behaviour for what the layer itself needs — child plugins, tasks,
//! event subscriptions, commands, the data folder and the log. The tests build the guests for
//! `wasm32-wasip2`, put them into a temporary `plugins/wasm/`, load the layer through its C
//! entry point and drive it like a server: they run tasks, fire events and run commands.

#![allow(
    unsafe_code,
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::missing_panics_doc,
    reason = "a test harness that implements a C ABI"
)]

use core::ffi::c_void;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard, PoisonError};

use soulshale_abi::commands::{
    CommandArg, CommandInvocation, CommandNode, CommandResult, CommandSpec, Sender,
};
use soulshale_abi::events::{
    BlockDropEvent, ConnectionCloseEvent, FormResponseEvent, GrowthBlocksEvent, LoginEvent,
    PlayerConfigureEvent, PlayerDeathEvent, PlayerJoinEvent, PlayerTextEvent, ResourcePacksOut,
    ServerCommandEvent, SubscribeSpec, event,
};
use soulshale_abi::hosting::{ChildPlugin, Hosting, JoinGate, JoinGateFn, child_state};
use soulshale_abi::lifecycle::{LastSave, LastSaveFn, LastSaveSpec, Lifecycle};
use soulshale_abi::players::ClientInfo;
use soulshale_abi::scheduler::{Scheduler, TaskSpec};
use soulshale_abi::services::{EconomyResult, EconomySpec, PlaceholderSpec, Services};
use soulshale_abi::slots::{DensityCreateFn, DensityFunctionSpec, DensityInstance, GenWorld};
use soulshale_abi::worlds::{WorldInfo, world_flag};
use soulshale_abi::{
    ABI_MAJOR, ABI_MINOR, BlockPos, ByteSink, Bytes, Ctx, DropFn, EventHeader, HostRoot, Items,
    ListSink, Owner, PluginId, Status, Str, StrBuf, Text, TextOut, Uuid, Vec3, WorldHandle, owner,
    status,
};

/// The generated stub tables.
#[allow(
    clippy::all,
    clippy::pedantic,
    missing_docs,
    reason = "generated from the ABI's definition"
)]
pub mod fake {
    include!(concat!(env!("OUT_DIR"), "/fake.rs"));

    /// Every stub: records its name, answers `NOT_FOUND`.
    pub fn called(name: &'static str) -> soulshale_abi::Status {
        super::host().calls.push(name);
        soulshale_abi::status::NOT_FOUND
    }
}

pub mod calls;
pub mod kept;
pub mod lists;
pub mod lookups;
pub mod recent;
pub mod says;
pub mod switches;
pub mod trims;

/// The layer's plugin id.
pub const LAYER: PluginId = 1;

/// A context on the global owner.
pub fn global() -> Ctx {
    1usize as Ctx
}

/// A context on world `w`.
pub fn world(w: u32) -> Ctx {
    (100 + w as usize) as Ctx
}

/// A context outside of any owner.
pub fn background() -> Ctx {
    2usize as Ctx
}

/// A child plugin.
#[derive(Debug, Clone)]
pub struct Child {
    pub id: PluginId,
    pub name: String,
    pub state: u32,
    pub removed: bool,
    /// The flags it was added with.
    pub flags: u32,
}

/// A queued task.
#[derive(Clone, Copy)]
pub struct Task {
    pub id: u64,
    pub plugin: PluginId,
    pub spec: TaskSpec,
}

// SAFETY: the fake host runs everything on the test thread.
unsafe impl Send for Task {}

/// A subscription.
#[derive(Clone, Copy)]
pub struct Sub {
    pub id: u64,
    pub plugin: PluginId,
    pub spec: SubscribeSpec,
}

// SAFETY: as above.
unsafe impl Send for Sub {}

/// A command tree.
#[derive(Clone)]
pub struct Cmd {
    pub plugin: PluginId,
    /// Its top-level name.
    pub name: String,
    /// Its first command and suggestion provider; 0 for none.
    pub numbers: (u32, u32),
    pub spec: CommandSpec,
}

// SAFETY: as above.
unsafe impl Send for Cmd {}

/// What the fake host knows.
#[derive(Default)]
pub struct Host {
    pub dir: PathBuf,
    pub log: Vec<(PluginId, u32, String)>,
    pub calls: Vec<&'static str>,
    pub children: Vec<Child>,
    pub tasks: Vec<Task>,
    pub subs: Vec<Sub>,
    pub commands: Vec<Cmd>,
    pub messages: Vec<String>,
    pub next: u64,
    /// The plugins an operator turned off: they get no child.
    pub off: Vec<String>,
    /// The services the layer offers, with the address of their tables.
    pub services: Vec<(String, usize)>,
    /// The functions plugins offer each other.
    pub offered: Vec<calls::Offered>,
    /// The console commands plugins ran.
    pub console: Vec<String>,
    /// The density functions plugins registered: how to create one, with its user data.
    pub densities: Vec<(DensityCreateFn, usize)>,
    /// An interface the host lacks, and the newest minor it has of it.
    pub lack: Option<(&'static str, u16)>,
    /// The placeholder providers.
    pub placeholders: Vec<Provider>,
    /// The economy provider.
    pub economy: Option<Bank>,
    /// The worlds that are unloaded: index and generation.
    pub unloaded: Vec<(u32, u32)>,
    /// Runs once, when the layer next says that a child is disabled.
    pub on_disabled: Option<Box<dyn FnOnce() + Send>>,
    /// The children's join gates.
    pub gates: Vec<(PluginId, Gate)>,
    /// The spawn's pitch of the worlds plugins opened.
    pub pitches: Vec<f32>,
    /// The operators set: the level and whether they may join a full server.
    pub operators: Vec<(u32, soulshale_abi::Bool)>,
    /// The trim jobs that wait.
    pub jobs: Vec<trims::Job>,
    /// The lists of places that wait.
    pub places: Vec<trims::Places>,
    /// The data pack checks that wait; none when the host takes none.
    pub checks: Option<Vec<trims::Check>>,
    /// The changes of the data packs plugins asked for: the action, the flags, the pack and the
    /// one beside it.
    pub packs: Vec<(u32, u32, String, String)>,
    /// The plugin whose task runs; the layer's own calls have none.
    pub running: Option<PluginId>,
    /// The child the layer speaks for in its callback.
    pub speaks: Option<PluginId>,
    /// The values plugins keep, by the entity or block entity and the full key: the type and bytes.
    pub kept: BTreeMap<(String, String), (u32, Vec<u8>)>,
    /// The attribute modifiers of the player Alex: the full id and the amount.
    pub modifiers: Vec<(String, f64)>,
    /// Who says that the player Alex is not pushed, and with which property.
    pub unpushed: Vec<(PluginId, u32)>,
    /// The profile lookups that wait for Mojang.
    pub lookups: Vec<lookups::Lookup>,
    /// What plugins asked for after the last save, with who asked.
    pub last_saves: Vec<(PluginId, LastCall)>,
}

/// A join gate, with the address of its data.
#[derive(Clone, Copy)]
pub struct Gate {
    ready: JoinGateFn,
    drop: Option<DropFn>,
    user: usize,
}

/// Whether the child `id` lets a player join now; none without a join gate.
pub fn lets_join(id: PluginId) -> Option<bool> {
    let gate = host().gates.iter().find(|(c, _)| *c == id)?.1;
    // SAFETY: the gate's own function and data, dropped with the child.
    Some(unsafe { (gate.ready)(gate.user as *mut c_void) } != 0)
}

/// A call after the last save, with the address of its data.
#[derive(Clone, Copy)]
pub struct LastCall {
    done: LastSaveFn,
    drop: Option<DropFn>,
    user: usize,
}

/// Tells the plugins how the last save of the stop ended.
pub fn last_save(saved: bool, missing: &str) {
    let save = LastSave {
        size: soulshale_abi::size_of::<LastSave>(),
        saved: saved.into(),
        missing: Str::new(missing),
    };
    // Taken before the loop: the layer logs in the calls, which needs the host's state.
    let calls = std::mem::take(&mut host().last_saves);
    for (_, call) in calls {
        let user = call.user as *mut c_void;
        // SAFETY: the plugin's functions with their data; the record lives for the call.
        unsafe {
            assert_eq!((call.done)(user, &raw const save), status::OK);
            if let Some(drop) = call.drop {
                drop(user);
            }
        }
    }
}

/// A placeholder provider.
#[derive(Clone)]
pub struct Provider {
    pub namespace: String,
    pub spec: PlaceholderSpec,
}

// SAFETY: as above.
unsafe impl Send for Provider {}

static HOST: Mutex<Option<Host>> = Mutex::new(None);

/// The fake host's state (never held while calling into the layer).
pub struct HostGuard(MutexGuard<'static, Option<Host>>);

impl std::ops::Deref for HostGuard {
    type Target = Host;
    fn deref(&self) -> &Host {
        self.0.as_ref().unwrap()
    }
}

impl std::ops::DerefMut for HostGuard {
    fn deref_mut(&mut self) -> &mut Host {
        self.0.as_mut().unwrap()
    }
}

/// The fake host.
pub fn host() -> HostGuard {
    let mut g = HOST.lock().unwrap_or_else(PoisonError::into_inner);
    if g.is_none() {
        *g = Some(Host::default());
    }
    HostGuard(g)
}

thread_local! {
    static LAST_ERROR: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

fn write_str(out: *mut StrBuf, s: &str) -> Status {
    // SAFETY: the caller's buffer.
    let Some(out) = (unsafe { out.as_mut() }) else {
        return status::INVALID_ARGUMENT;
    };
    out.len = s.len();
    if s.len() > out.cap {
        return status::BUFFER_TOO_SMALL;
    }
    // SAFETY: checked: the buffer holds `cap` bytes.
    unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), out.ptr, s.len()) };
    status::OK
}

fn text(s: Str) -> String {
    if s.ptr.is_null() {
        return String::new();
    }
    // SAFETY: the caller's string, valid for the call.
    String::from_utf8_lossy(unsafe { core::slice::from_raw_parts(s.ptr, s.len) }).into_owned()
}

unsafe extern "C" fn root_interface(
    _plugin: PluginId,
    name: Str,
    major: u16,
    min_minor: u16,
    minor_out: *mut u16,
) -> *const c_void {
    let name = text(name);
    if major != ABI_MAJOR {
        return core::ptr::null();
    }
    let (table, minor): (*const c_void, u16) = match name.as_str() {
        "soulshale.lifecycle" => (
            core::ptr::from_ref(&LIFECYCLE).cast(),
            fake::f_lifecycle::TABLE.minor,
        ),
        "soulshale.hosting" => (
            core::ptr::from_ref(&HOSTING).cast(),
            fake::f_hosting::TABLE.minor,
        ),
        "soulshale.scheduler" => (
            core::ptr::from_ref(&SCHEDULER).cast(),
            fake::f_scheduler::TABLE.minor,
        ),
        "soulshale.events" => (
            core::ptr::from_ref(&EVENTS).cast(),
            fake::f_events::TABLE.minor,
        ),
        "soulshale.commands" => (
            core::ptr::from_ref(&COMMANDS).cast(),
            fake::f_commands::TABLE.minor,
        ),
        "soulshale.players" => (
            core::ptr::from_ref(&PLAYERS).cast(),
            fake::f_players::TABLE.minor,
        ),
        "soulshale.worlds" => (
            core::ptr::from_ref(&WORLDS).cast(),
            fake::f_worlds::TABLE.minor,
        ),
        "soulshale.backups" => (
            core::ptr::from_ref(&recent::BACKUPS).cast(),
            fake::f_backups::TABLE.minor,
        ),
        "soulshale.server" => (
            core::ptr::from_ref(&recent::SERVER).cast(),
            fake::f_server::TABLE.minor,
        ),
        "soulshale.slots" => (
            core::ptr::from_ref(&SLOTS).cast(),
            fake::f_slots::TABLE.minor,
        ),
        "soulshale.network" => (
            core::ptr::from_ref(&NETWORK).cast(),
            fake::f_network::TABLE.minor,
        ),
        "soulshale.items" => (
            core::ptr::from_ref(&ITEMS).cast(),
            fake::f_items::TABLE.minor,
        ),
        "soulshale.services" => (
            core::ptr::from_ref(&SERVICES).cast(),
            fake::f_services::TABLE.minor,
        ),
        "soulshale.structures" => (
            core::ptr::from_ref(&STRUCTURES).cast(),
            fake::f_structures::TABLE.minor,
        ),
        "soulshale.interop" => (
            core::ptr::from_ref(&calls::INTEROP).cast(),
            fake::f_interop::TABLE.minor,
        ),
        "soulshale.data" => (
            core::ptr::from_ref(&trims::DATA).cast(),
            fake::f_data::TABLE.minor,
        ),
        "soulshale.entities" => (
            core::ptr::from_ref(&says::ENTITIES).cast(),
            fake::f_entities::TABLE.minor,
        ),
        "soulshale.blocks" => (
            core::ptr::from_ref(&kept::BLOCKS).cast(),
            fake::f_blocks::TABLE.minor,
        ),
        "soulshale.trim" => (
            core::ptr::from_ref(&trims::TRIM).cast(),
            fake::f_trim::TABLE.minor,
        ),
        "soulshale.bedrock" => (
            core::ptr::from_ref(&BEDROCK).cast(),
            fake::f_bedrock::TABLE.minor,
        ),
        "soulshale.translations" => (
            core::ptr::from_ref(&TRANSLATIONS).cast(),
            fake::f_translations::TABLE.minor,
        ),
        other => match fake::table(other) {
            Some(t) => t,
            None => return core::ptr::null(),
        },
    };
    let minor = match host().lack {
        Some((lacking, newest)) if lacking == name => newest,
        _ => minor,
    };
    if min_minor > minor {
        return core::ptr::null();
    }
    // SAFETY: null or the caller's place.
    if let Some(out) = unsafe { minor_out.as_mut() } {
        *out = minor;
    }
    table
}

unsafe extern "C" fn root_log(plugin: PluginId, level: u32, message: Str) {
    let m = text(message);
    eprintln!("[{plugin:#x} {level}] {m}");
    host().log.push((plugin, level, m));
}

unsafe extern "C" fn root_last_error(out: *mut StrBuf) -> Status {
    let e = LAST_ERROR.with_borrow(Clone::clone);
    if e.is_empty() {
        return status::NOT_FOUND;
    }
    write_str(out, &e)
}

/// The root table.
pub static ROOT: HostRoot = HostRoot {
    size: soulshale_abi::size_of::<HostRoot>(),
    abi_major: ABI_MAJOR,
    abi_minor: ABI_MINOR,
    interface: root_interface,
    log: root_log,
    last_error: root_last_error,
};

fn fail(s: Status, message: &str) -> Status {
    LAST_ERROR.with_borrow_mut(|e| *e = message.to_owned());
    s
}

// ---- lifecycle ----

unsafe extern "C" fn data_dir(plugin: PluginId, out: *mut StrBuf) -> Status {
    let h = host();
    let dir = if plugin == LAYER {
        h.dir.clone()
    } else {
        match h.children.iter().find(|c| c.id == plugin) {
            Some(c) => h.dir.join(&c.name),
            None => return fail(status::NOT_FOUND, "no such plugin"),
        }
    };
    drop(h);
    write_str(out, &dir.display().to_string())
}

unsafe extern "C" fn provide_service(
    _plugin: PluginId,
    name: Str,
    _version: u32,
    table: soulshale_abi::Ptr,
) -> Status {
    host().services.push((text(name), table as usize));
    status::OK
}

unsafe extern "C" fn after_last_save(plugin: PluginId, spec: *const LastSaveSpec) -> Status {
    // SAFETY: the caller's record, valid for the call.
    let spec = unsafe { &*spec };
    let call = LastCall {
        done: spec.done,
        drop: spec.drop,
        user: spec.user as usize,
    };
    host().last_saves.push((plugin, call));
    status::OK
}

static LIFECYCLE: Lifecycle = Lifecycle {
    after_last_save,
    data_dir,
    provide_service,
    ..fake::f_lifecycle::TABLE
};

// ---- hosting ----

unsafe extern "C" fn add_child(
    _plugin: PluginId,
    spec: *const ChildPlugin,
    out: *mut PluginId,
) -> Status {
    // SAFETY: the layer's record.
    let spec = unsafe { &*spec };
    let name = text(spec.id);
    let mut h = host();
    if h.children.iter().any(|c| c.name == name && !c.removed) {
        return fail(status::INVALID_ARGUMENT, "the plugin id is in use");
    }
    if h.off.contains(&name) {
        return fail(status::DENIED, "it is turned off");
    }
    let id = 0x100 + u32::try_from(h.children.len()).unwrap();
    h.children.push(Child {
        id,
        name,
        state: 0,
        removed: false,
        flags: spec.flags,
    });
    std::fs::create_dir_all(h.dir.join(text(spec.id))).unwrap();
    // SAFETY: the layer's place.
    unsafe { *out = id };
    status::OK
}

/// The user data that calls on other threads ([`chat_to`], [`run_background`]) use: how many do,
/// and its drop function once its child is removed. As in the server it lives until they end.
static IN_CALLS: Mutex<BTreeMap<usize, InCalls>> = Mutex::new(BTreeMap::new());

#[derive(Default)]
struct InCalls {
    calls: usize,
    drop: Option<DropFn>,
}

/// A call that uses some user data, from before its registration can go.
struct InCall(usize);

impl InCall {
    /// Call it with the host locked, which still has the registration.
    fn new(user: *mut c_void) -> InCall {
        IN_CALLS
            .lock()
            .unwrap()
            .entry(user.addr())
            .or_default()
            .calls += 1;
        InCall(user.addr())
    }
}

impl Drop for InCall {
    fn drop(&mut self) {
        let last = {
            let mut all = IN_CALLS.lock().unwrap();
            let of = all.get_mut(&self.0).unwrap();
            of.calls -= 1;
            (of.calls == 0).then(|| all.remove(&self.0).unwrap().drop)
        };
        if let Some(Some(drop)) = last {
            // SAFETY: the registration's own drop function and data; no call uses it any more.
            unsafe { drop(self.0 as *mut c_void) };
        }
    }
}

/// Drops the user data of a removed registration, now or with the last call that uses it.
fn drop_unused(user: *mut c_void, drop: DropFn) {
    if let Some(of) = IN_CALLS.lock().unwrap().get_mut(&user.addr()) {
        of.drop = Some(drop);
        return;
    }
    // SAFETY: the registration's own drop function and data.
    unsafe { drop(user) };
}

unsafe extern "C" fn remove_child(_plugin: PluginId, child: PluginId) -> Status {
    let (tasks, subs) = {
        let mut h = host();
        let Some(c) = h.children.iter_mut().find(|c| c.id == child && !c.removed) else {
            return fail(status::NOT_FOUND, "no such child");
        };
        c.removed = true;
        c.state = 2;
        let tasks: Vec<Task> = h
            .tasks
            .iter()
            .filter(|t| t.plugin == child)
            .copied()
            .collect();
        h.tasks.retain(|t| t.plugin != child);
        let subs: Vec<Sub> = h
            .subs
            .iter()
            .filter(|s| s.plugin == child)
            .copied()
            .collect();
        h.subs.retain(|s| s.plugin != child);
        h.unpushed.retain(|(p, _)| *p != child);
        (tasks, subs)
    };
    let gate = {
        let mut h = host();
        let at = h.gates.iter().position(|(c, _)| *c == child);
        at.map(|at| h.gates.swap_remove(at).1)
    };
    if let Some(Gate {
        drop: Some(d),
        user,
        ..
    }) = gate
    {
        // SAFETY: the gate's own drop function and data.
        unsafe { d(user as *mut c_void) };
    }
    // As at an unload: queued tasks never run; their data and the handlers' are dropped.
    for t in tasks {
        if let Some(d) = t.spec.drop {
            drop_unused(t.spec.user, d);
        }
    }
    for s in subs {
        if let Some(d) = s.spec.drop {
            drop_unused(s.spec.user, d);
        }
    }
    status::OK
}

unsafe extern "C" fn set_child_state(_plugin: PluginId, child: PluginId, state: u32) -> Status {
    let mut h = host();
    match h.children.iter_mut().find(|c| c.id == child && !c.removed) {
        Some(c) => c.state = state,
        None => return fail(status::NOT_FOUND, "no such child"),
    }
    let then = h.on_disabled.take_if(|_| state == child_state::DISABLED);
    drop(h);
    if let Some(then) = then {
        then();
    }
    status::OK
}

unsafe extern "C" fn set_join_gate(
    _plugin: PluginId,
    child: PluginId,
    gate: *const JoinGate,
) -> Status {
    // SAFETY: the layer's record.
    let gate = unsafe { &*gate };
    let gate = Gate {
        ready: gate.ready,
        drop: gate.drop,
        user: gate.user as usize,
    };
    let mut h = host();
    assert!(!h.gates.iter().any(|(c, _)| *c == child), "one gate each");
    h.gates.push((child, gate));
    status::OK
}

static HOSTING: Hosting = Hosting {
    speak_for: says::speak_for,
    set_join_gate,
    add_child,
    remove_child,
    set_child_state,
    ..fake::f_hosting::TABLE
};

// ---- scheduler ----

unsafe extern "C" fn schedule(plugin: PluginId, spec: *const TaskSpec, out: *mut u64) -> Status {
    // SAFETY: the caller's record.
    let spec = unsafe { *spec };
    let mut h = host();
    h.next += 1;
    let id = h.next;
    h.tasks.push(Task { id, plugin, spec });
    // SAFETY: the caller's place.
    unsafe { *out = id };
    status::OK
}

/// Cancels every task of `plugin`, on this thread; how many there were.
pub fn cancel_tasks(plugin: PluginId) -> usize {
    let of = |t: &&Task| t.plugin == plugin;
    let tasks: Vec<u64> = host().tasks.iter().filter(of).map(|t| t.id).collect();
    for id in &tasks {
        // SAFETY: a task of this plugin.
        let _ = unsafe { cancel(plugin, *id) };
    }
    tasks.len()
}

unsafe extern "C" fn cancel(plugin: PluginId, task: u64) -> Status {
    let t = {
        let mut h = host();
        let t = h
            .tasks
            .iter()
            .position(|t| t.id == task && t.plugin == plugin);
        t.map(|i| h.tasks.remove(i))
    };
    if let Some(t) = t
        && let Some(d) = t.spec.drop
    {
        // SAFETY: the task's own drop function and data.
        unsafe { d(t.spec.user) };
    }
    status::OK
}

unsafe extern "C" fn current(ctx: Ctx, out: *mut Owner) -> Status {
    let v = ctx as usize;
    let (kind, index) = if v >= 100 {
        (owner::WORLD, (v - 100) as u32)
    } else if ctx == background() {
        (owner::BACKGROUND, 0)
    } else {
        (owner::GLOBAL, 0)
    };
    // SAFETY: the caller's place.
    unsafe {
        *out = Owner {
            kind,
            world: WorldHandle {
                index,
                generation: 1,
            },
            pos: BlockPos { x: 0, y: 0, z: 0 },
            entity: Uuid::from_u128(0),
        };
    }
    status::OK
}

/// The scheduler table.
pub static SCHEDULER: Scheduler = Scheduler {
    schedule,
    cancel,
    current,
    ..fake::f_scheduler::TABLE
};

/// Runs the background task of `plugin` once, on another thread.
pub fn run_background(plugin: PluginId) -> std::thread::JoinHandle<()> {
    let h = host();
    let mut of = h.tasks.iter().filter(|t| t.plugin == plugin);
    let task = *of
        .find(|t| t.spec.owner.kind == owner::BACKGROUND)
        .expect("it has a background task");
    let in_call = InCall::new(task.spec.user);
    std::thread::spawn(move || {
        let (task, _in_call) = (task, in_call);
        // SAFETY: the task's own function and data, which lives until the call ends.
        let _ = unsafe { (task.spec.run)(task.spec.user, background()) };
    })
}

/// Runs every due task once (in `ctx`); tasks with a delay stay queued, and so do background
/// tasks ([`run_background`]). Returns how many ran.
pub fn run_tasks(ctx: Ctx) -> usize {
    let due: Vec<Task> = host()
        .tasks
        .iter()
        .filter(|t| t.spec.delay_ticks == 0 && t.spec.owner.kind != owner::BACKGROUND)
        .copied()
        .collect();
    for t in &due {
        let still = host().tasks.iter().any(|x| x.id == t.id);
        if !still {
            continue;
        }
        host().running = Some(t.plugin);
        // SAFETY: the task's own function and data.
        let _ = unsafe { (t.spec.run)(t.spec.user, ctx) };
        host().running = None;
        if t.spec.period_ticks == 0 {
            let removed = {
                let mut h = host();
                let i = h.tasks.iter().position(|x| x.id == t.id);
                i.map(|i| h.tasks.remove(i))
            };
            if let Some(t) = removed
                && let Some(d) = t.spec.drop
            {
                // SAFETY: as above.
                unsafe { d(t.spec.user) };
            }
        }
    }
    due.len()
}

/// Runs the global tasks until `done`, also those that come from another thread.
pub fn run_until(done: impl Fn() -> bool) {
    let start = std::time::Instant::now();
    while !done() {
        assert!(start.elapsed().as_secs() < 120, "it takes too long");
        run_tasks(global());
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Lets the time of the layer's delayed tasks come; their delays in ticks.
pub fn skip_delays() -> Vec<u64> {
    let mut h = host();
    let delayed = h
        .tasks
        .iter_mut()
        .filter(|t| t.plugin == LAYER && t.spec.delay_ticks > 0);
    delayed
        .map(|t| std::mem::take(&mut t.spec.delay_ticks))
        .collect()
}

// ---- events ----

unsafe extern "C" fn subscribe(
    plugin: PluginId,
    spec: *const SubscribeSpec,
    out: *mut u64,
) -> Status {
    // SAFETY: the caller's record.
    let spec = unsafe { *spec };
    let mut h = host();
    h.next += 1;
    let id = h.next;
    h.subs.push(Sub { id, plugin, spec });
    // SAFETY: the caller's place.
    unsafe { *out = id };
    status::OK
}

unsafe extern "C" fn unsubscribe(plugin: PluginId, handler: u64) -> Status {
    let s = {
        let mut h = host();
        let i = h
            .subs
            .iter()
            .position(|s| s.id == handler && s.plugin == plugin);
        i.map(|i| h.subs.remove(i))
    };
    if let Some(s) = s
        && let Some(d) = s.spec.drop
    {
        // SAFETY: the handler's own drop function and data.
        unsafe { d(s.spec.user) };
    }
    status::OK
}

static EVENTS: soulshale_abi::events::Events = soulshale_abi::events::Events {
    subscribe,
    unsubscribe,
    ..fake::f_events::TABLE
};

/// Fires the event `record` starts to the handlers of `plugin`, as the server does.
pub fn fire_to<E>(plugin: PluginId, ctx: Ctx, record: &mut E) {
    let header: *mut EventHeader = core::ptr::from_mut(record).cast();
    // SAFETY: every event record starts with its header.
    let kind = unsafe { (*header).kind };
    let of = |s: &&Sub| s.plugin == plugin && s.spec.kind == kind;
    let subs: Vec<Sub> = host().subs.iter().filter(of).copied().collect();
    for s in subs {
        // SAFETY: the handler's own function and data; the record lives for the call.
        let _ = unsafe { (s.spec.run)(s.spec.user, ctx, header) };
    }
}

/// Removes the handlers `plugin` has for events of `kind`, as when the plugin removes them.
pub fn remove_handlers(plugin: PluginId, kind: u32) {
    let of = |s: &&Sub| s.plugin == plugin && s.spec.kind == kind;
    let subs: Vec<u64> = host().subs.iter().filter(of).map(|s| s.id).collect();
    for id in subs {
        // SAFETY: a handler of this plugin.
        let _ = unsafe { unsubscribe(plugin, id) };
    }
}

/// Fires a chat message to every chat handler (of plugins that are not removed or
/// disabled); answers, after each handler, its plugin and whether the event was cancelled.
pub fn chat(ctx: Ctx, message: &str) -> Vec<(PluginId, bool)> {
    chat_to(None, ctx, message)
}

/// [`chat`] for the handlers of the plugin `only` alone.
pub fn chat_to(only: Option<PluginId>, ctx: Ctx, message: &str) -> Vec<(PluginId, bool)> {
    chat_on(only, (ctx, false), message)
}

/// [`chat_to`] on a chat thread of the server (`subscribe_flag::BESIDE_TICKS`), whose context
/// names the global owner.
pub fn chat_beside(only: PluginId, message: &str) -> Vec<(PluginId, bool)> {
    chat_on(Some(only), (global(), true), message)
}

fn chat_on(
    only: Option<PluginId>,
    (ctx, beside): (Ctx, bool),
    message: &str,
) -> Vec<(PluginId, bool)> {
    let subs: Vec<(Sub, InCall)> = {
        let h = host();
        h.subs
            .iter()
            .filter(|s| s.spec.kind == event::PLAYER_CHAT)
            .filter(|s| only.is_none_or(|plugin| s.plugin == plugin))
            .filter(|s| {
                h.children
                    .iter()
                    .any(|c| c.id == s.plugin && !c.removed && c.state != 2)
            })
            .map(|s| (*s, InCall::new(s.spec.user)))
            .collect()
    };
    let mut e = PlayerTextEvent {
        header: EventHeader {
            size: soulshale_abi::size_of::<PlayerTextEvent>(),
            kind: event::PLAYER_CHAT,
            cancelled: 0,
        },
        player: Uuid::from_u128(7),
        name: Str::new("Alex"),
        text: Str::new(message),
        text_out: core::ptr::null(),
        recipients: soulshale_abi::Items::EMPTY,
        receives: soulshale_abi::ItemsMut {
            ptr: core::ptr::null_mut(),
            len: 0,
        },
        renderer_out: core::ptr::null(),
        signature: Bytes::new(&[]),
        timestamp: 0,
        salt: 0,
        unlogged: 0,
        pieces_out: core::ptr::null(),
        beside: beside.into(),
    };
    let mut after = Vec::new();
    for (s, _in_call) in subs {
        // SAFETY: the handler's own function and data; the record lives for the call.
        let _ = unsafe { (s.spec.run)(s.spec.user, ctx, &raw mut e.header) };
        let size = soulshale_abi::size_of::<PlayerTextEvent>();
        assert_eq!(
            e.header.size, size,
            "the next handler gets the whole record"
        );
        after.push((s.plugin, e.header.cancelled != 0));
    }
    after
}

/// Fires a click on a block of which `refused` is refused already; answers what is after the
/// handlers.
pub fn click(refused: u64) -> u64 {
    // SAFETY: a record of numbers, for which zero is a value.
    let mut e: soulshale_abi::events::InteractEvent = unsafe { core::mem::zeroed() };
    e.header.size = soulshale_abi::size_of::<soulshale_abi::events::InteractEvent>();
    e.header.kind = event::PLAYER_INTERACT;
    e.refused = refused;
    fire((&raw mut e).cast());
    e.refused
}

/// Fires `GAMEPLAY_ACTION` with an action: whether a handler left it cancelled.
pub fn gameplay_action(action: u32) -> bool {
    // SAFETY: a record of numbers and handles, for which zero is a value.
    let mut e: soulshale_abi::events::ActionEvent = unsafe { core::mem::zeroed() };
    e.header.size = soulshale_abi::size_of::<soulshale_abi::events::ActionEvent>();
    e.header.kind = event::GAMEPLAY_ACTION;
    e.action = action;
    fire((&raw mut e).cast());
    e.header.cancelled != 0
}

/// Calls every handler of the event's kind with it.
fn fire(e: *mut EventHeader) {
    // SAFETY: the caller's record.
    let EventHeader { kind, size, .. } = unsafe { *e };
    let subs: Vec<Sub> = host()
        .subs
        .iter()
        .filter(|s| s.spec.kind == kind)
        .copied()
        .collect();
    for s in subs {
        // SAFETY: the handler's own function and data; the record lives for the call.
        let _ = unsafe { (s.spec.run)(s.spec.user, global(), e) };
        // SAFETY: as above.
        let after = unsafe { (*e).size };
        assert_eq!(after, size, "the next handler gets the whole record");
    }
}

unsafe extern "C" fn set_text(state: *mut c_void, new: Str, _format: u32) {
    // SAFETY: `state` is the text of a [`text_out`].
    unsafe { *state.cast::<Option<String>>() = Some(text(new)) };
}

fn text_out(new: &mut Option<String>) -> TextOut {
    TextOut {
        size: soulshale_abi::size_of::<TextOut>(),
        state: core::ptr::from_mut(new).cast(),
        set: set_text,
    }
}

/// The player Alex runs the command `line`: the line a handler puts in its place.
pub fn player_command(line: &str) -> Option<String> {
    let mut new = None;
    let out = text_out(&mut new);
    let mut e = PlayerTextEvent {
        header: EventHeader {
            size: soulshale_abi::size_of::<PlayerTextEvent>(),
            kind: event::PLAYER_COMMAND,
            cancelled: 0,
        },
        player: Uuid::from_u128(7),
        name: Str::new("Alex"),
        text: Str::new(line),
        text_out: &raw const out,
        recipients: Items::EMPTY,
        receives: soulshale_abi::ItemsMut {
            ptr: core::ptr::null_mut(),
            len: 0,
        },
        renderer_out: core::ptr::null(),
        signature: Bytes::new(&[]),
        timestamp: 0,
        salt: 0,
        unlogged: 0,
        pieces_out: core::ptr::null(),
        beside: 0,
    };
    fire(&raw mut e.header);
    new
}

/// The console got `lines` (flags and text) and `dropped` more that did not fit.
#[allow(dead_code, reason = "not every test binary uses it")]
pub fn console_lines(lines: &[(u32, &str)], dropped: u32) {
    use soulshale_abi::events::{LogLine, ServerLogEvent};
    let lines: Vec<LogLine> = (1..)
        .zip(lines)
        .map(|(seq, (flags, text))| LogLine {
            size: soulshale_abi::size_of::<LogLine>(),
            level: soulshale_abi::log_level::INFO,
            flags: *flags,
            time: 0,
            seq,
            plugin: Str::EMPTY,
            text: Str::new(text),
        })
        .collect();
    let mut e = ServerLogEvent {
        header: EventHeader {
            size: soulshale_abi::size_of::<ServerLogEvent>(),
            kind: event::SERVER_LOG,
            cancelled: 0,
        },
        lines: Items::new(&lines),
        dropped,
    };
    fire(&raw mut e.header);
}

/// Somebody types the command `line` in the console: whether a handler cancelled it.
pub fn server_command(line: &str) -> bool {
    let mut new = None;
    let out = text_out(&mut new);
    let mut e = ServerCommandEvent {
        header: EventHeader {
            size: soulshale_abi::size_of::<ServerCommandEvent>(),
            kind: event::SERVER_COMMAND,
            cancelled: 0,
        },
        command: Str::new(line),
        command_out: &raw const out,
        sender: 0,
        address: Str::EMPTY,
        answer: 0,
        typed: soulshale_abi::commands::typed::YES,
    };
    fire(&raw mut e.header);
    e.header.cancelled != 0
}

/// The player Alex writes a sign: the lines the handlers set.
#[allow(dead_code, reason = "not every test binary uses it")]
pub fn sign_change() -> Option<String> {
    let mut new = None;
    let out = text_out(&mut new);
    let mut e = soulshale_abi::events::SignChangeEvent {
        header: EventHeader {
            size: soulshale_abi::size_of::<soulshale_abi::events::SignChangeEvent>(),
            kind: event::SIGN_CHANGE,
            cancelled: 0,
        },
        world: soulshale_abi::WorldHandle::NONE,
        player: Uuid::from_u128(7),
        pos: soulshale_abi::BlockPos { x: 0, y: 64, z: 0 },
        front: 1,
        lines: Items::EMPTY,
        lines_out: &raw const out,
        lines_json: Items::EMPTY,
    };
    fire(&raw mut e.header);
    new
}

/// What the handlers of a login left: refused, the message and the profile they set.
pub type Login = (bool, Option<String>, Option<String>);

/// The player Alex logs in (`kind`: one of the login events), refused by the server or not.
pub fn login(kind: u32, refused: bool) -> Login {
    let (mut message, mut profile) = (None, None);
    let (message_out, profile_out) = (text_out(&mut message), text_out(&mut profile));
    let mut e = LoginEvent {
        header: EventHeader {
            size: soulshale_abi::size_of::<LoginEvent>(),
            kind,
            cancelled: u32::from(refused),
        },
        player: Uuid::from_u128(7),
        name: Str::new("Alex"),
        address: Str::new("127.0.0.1"),
        reason: u32::from(refused),
        message: Str::EMPTY,
        message_out: &raw const message_out,
        hostname: Str::new("localhost:25565"),
        properties: Str::EMPTY,
        profile_out: &raw const profile_out,
        handshake_host: Str::new("sent.example.org:25565"),
    };
    fire(&raw mut e.header);
    let refused = e.header.cancelled != 0;
    (refused, message, profile)
}

/// The end of a connection of the player Alex, who `joined` with it or not.
#[allow(dead_code, reason = "not every test binary uses it")]
pub fn connection_close(joined: bool) {
    let mut e = ConnectionCloseEvent {
        header: EventHeader {
            size: soulshale_abi::size_of::<ConnectionCloseEvent>(),
            kind: event::PLAYER_CONNECTION_CLOSE,
            cancelled: 0,
        },
        player: Uuid::from_u128(7),
        name: Str::new("Alex"),
        address: Str::new("127.0.0.1"),
        joined: u32::from(joined),
    };
    fire(&raw mut e.header);
}

/// The resource packs the handlers of `PLAYER_CONFIGURE` offer the player Alex: their URLs.
#[allow(dead_code, reason = "not every test binary uses it")]
pub fn configure() -> Vec<String> {
    unsafe extern "C" fn add(
        state: *mut c_void,
        _id: Uuid,
        url: Str,
        _hash: Str,
        _prompt: soulshale_abi::Text,
        _required: soulshale_abi::Bool,
    ) -> Status {
        // SAFETY: `state` is the list below, and the texts live for the call.
        let (packs, url) = unsafe { (&mut *state.cast::<Vec<String>>(), url.to_str()) };
        let url = url.unwrap_or_default();
        if url.is_empty() {
            return status::INVALID_ARGUMENT;
        }
        packs.push(url.to_owned());
        status::OK
    }
    let subs: Vec<Sub> = host()
        .subs
        .iter()
        .filter(|s| s.spec.kind == event::PLAYER_CONFIGURE)
        .copied()
        .collect();
    let mut packs: Vec<String> = Vec::new();
    let out = ResourcePacksOut {
        size: soulshale_abi::size_of::<ResourcePacksOut>(),
        state: (&raw mut packs).cast(),
        add,
    };
    let mut e = PlayerConfigureEvent {
        header: EventHeader {
            size: soulshale_abi::size_of::<PlayerConfigureEvent>(),
            kind: event::PLAYER_CONFIGURE,
            cancelled: 0,
        },
        player: Uuid::from_u128(7),
        name: Str::new("Alex"),
        address: Str::new("127.0.0.1"),
        hostname: Str::new("localhost:25565"),
        locale: Str::new("en_us"),
        protocol: 770,
        connection: 1,
        packs_out: &raw const out,
    };
    for s in subs {
        // SAFETY: the handler's own function and data; the record lives for the call.
        let _ = unsafe { (s.spec.run)(s.spec.user, global(), &raw mut e.header) };
    }
    packs
}

/// Fires a join of the player Alex to every join handler (of plugins that are not removed or
/// disabled).
pub fn join(ctx: Ctx) {
    let subs: Vec<Sub> = {
        let h = host();
        h.subs
            .iter()
            .filter(|s| s.spec.kind == event::PLAYER_JOIN)
            .filter(|s| {
                h.children
                    .iter()
                    .any(|c| c.id == s.plugin && !c.removed && c.state != 2)
            })
            .copied()
            .collect()
    };
    let mut e = PlayerJoinEvent {
        header: EventHeader {
            size: soulshale_abi::size_of::<PlayerJoinEvent>(),
            kind: event::PLAYER_JOIN,
            cancelled: 0,
        },
        player: Uuid::from_u128(7),
        name: Str::new("Alex"),
        world: WorldHandle {
            index: 0,
            generation: 1,
        },
        message: Str::new(""),
        message_out: core::ptr::null(),
        reason: 0,
    };
    for s in subs {
        // SAFETY: the handler's own function and data; the record lives for the call.
        let _ = unsafe { (s.spec.run)(s.spec.user, ctx, &raw mut e.header) };
    }
}

// ---- commands, players, items ----

unsafe extern "C" fn add_command(plugin: PluginId, spec: *const CommandSpec) -> Status {
    // SAFETY: the caller's record.
    let spec = unsafe { *spec };
    // SAFETY: the caller's nodes, valid for the call.
    let nodes = unsafe { spec.nodes.as_slice() };
    let first = |number: fn(&CommandNode) -> u32| nodes.iter().map(number).find(|n| *n != 0);
    host().commands.push(Cmd {
        plugin,
        name: nodes.first().map(|n| text(n.name)).unwrap_or_default(),
        numbers: (
            first(|n| n.executes).unwrap_or(0),
            first(|n| n.suggests).unwrap_or(0),
        ),
        spec,
    });
    status::OK
}

unsafe extern "C" fn remove_command(plugin: PluginId, name: Str, out: *mut u32) -> Status {
    let name = text(name);
    let commands = &mut host().commands;
    let before = commands.len();
    commands.retain(|c| c.plugin != plugin || c.name != name);
    // SAFETY: the caller's place.
    unsafe { *out = u32::from(commands.len() < before) };
    status::OK
}

unsafe extern "C" fn run_console(_plugin: PluginId, line: Str) -> Status {
    host().console.push(text(line));
    status::OK
}

static COMMANDS: soulshale_abi::commands::Commands = soulshale_abi::commands::Commands {
    add: add_command,
    remove: remove_command,
    run_console,
    run: run_line,
    select: recent::select,
    permission_states: recent::permission_states,
    ..fake::f_commands::TABLE
};

/// Runs a plugin's command without arguments, nested in the caller as the server does.
unsafe extern "C" fn run_line(
    ctx: Ctx,
    _world: WorldHandle,
    sender: *const Sender,
    line: Str,
    out: *mut CommandResult,
) -> Status {
    let line = text(line);
    let cmd = host().commands.iter().find(|c| c.name == line).cloned();
    let Some(cmd) = cmd else {
        return fake::called("commands.run");
    };
    let (code, result) = execute(&cmd, ctx, sender, cmd.numbers.0, &line, &[]);
    // SAFETY: the caller's place; plain data, for which zero is valid.
    unsafe {
        *out = core::mem::zeroed();
        (*out).known = 1;
        (*out).parsed = 1;
        (*out).successes = i32::from(code == status::OK);
        (*out).result = result;
    }
    status::OK
}

// ---- services ----

unsafe extern "C" fn placeholder_register(
    _plugin: PluginId,
    spec: *const PlaceholderSpec,
) -> Status {
    // SAFETY: the caller's record.
    let spec = unsafe { *spec };
    host().placeholders.push(Provider {
        namespace: text(spec.namespace),
        spec,
    });
    status::OK
}

/// Resolves a text that is one placeholder, `%<namespace>_<params>%`.
unsafe extern "C" fn placeholder_resolve(
    _plugin: PluginId,
    player: *const Uuid,
    whole: Str,
    _flags: u32,
    out: *mut StrBuf,
) -> Status {
    // SAFETY: null or the caller's.
    let player = unsafe { player.as_ref() }.copied();
    let whole = text(whole);
    let (_, value) = placeholder(player, &whole);
    write_str(out, &value.unwrap_or(whole))
}

/// Asks the provider of the placeholder `text`; its status and value.
pub fn placeholder(player: Option<Uuid>, text: &str) -> (Status, Option<String>) {
    unsafe extern "C" fn write(state: *mut c_void, bytes: Bytes) {
        // SAFETY: `state` is the text below; the bytes are valid for the call.
        unsafe {
            (*state.cast::<Vec<u8>>())
                .extend_from_slice(core::slice::from_raw_parts(bytes.ptr, bytes.len));
        }
    }
    let (namespace, params) = text.trim_matches('%').split_once('_').unwrap();
    let provider = host()
        .placeholders
        .iter()
        .find(|p| p.namespace == namespace)
        .cloned();
    let Some(provider) = provider else {
        return (status::NOT_FOUND, None);
    };
    let mut value = Vec::<u8>::new();
    let sink = ByteSink {
        size: soulshale_abi::size_of::<ByteSink>(),
        state: (&raw mut value).cast(),
        write,
    };
    let player = player
        .as_ref()
        .map_or(core::ptr::null(), core::ptr::from_ref);
    // SAFETY: the provider's function and data; the rest lives during the call.
    let code = unsafe {
        (provider.spec.resolve)(
            provider.spec.user,
            player,
            Str::new(params),
            &raw const sink,
        )
    };
    let value = (code == status::OK).then(|| String::from_utf8(value).unwrap());
    (code, value)
}

/// An economy provider.
#[derive(Clone, Copy)]
pub struct Bank(EconomySpec);

// SAFETY: its functions may run on every thread.
unsafe impl Send for Bank {}

/// Keeps the last economy provider.
unsafe extern "C" fn economy_register(_: PluginId, spec: *const EconomySpec) -> Status {
    // SAFETY: the caller's record.
    host().economy = Some(Bank(unsafe { *spec }));
    status::OK
}

/// Asks the provider, whose answer is the call's.
unsafe extern "C" fn economy_change(
    _: PluginId,
    kind: u32,
    account: Uuid,
    other: Uuid,
    currency: Str,
    amount: f64,
    out: *mut EconomyResult,
) -> Status {
    let Some(Bank(spec)) = host().economy else {
        return status::NOT_FOUND;
    };
    // SAFETY: the provider's own function and data, and the caller's values.
    unsafe { (spec.change)(spec.user, kind, account, other, currency, amount, out) }
}

static SERVICES: Services = Services {
    economy_register,
    economy_change,
    placeholder_register,
    placeholder_resolve,
    ..fake::f_services::TABLE
};

unsafe extern "C" fn send_message(_plugin: PluginId, _player: Uuid, message: Text) -> Status {
    host().messages.push(text(message.text));
    status::OK
}

/// The client of the player Alex; no other player is online.
unsafe extern "C" fn client(
    _plugin: PluginId,
    player: Uuid,
    out: *const ListSink<ClientInfo>,
) -> Status {
    if player.to_u128() != 7 {
        return status::NOT_FOUND;
    }
    // SAFETY: plain data, for which zero is valid.
    let mut info: ClientInfo = unsafe { core::mem::zeroed() };
    info.size = soulshale_abi::size_of::<ClientInfo>();
    info.protocol = 770;
    info.handshake_host = Str::new("sent.example.org");
    // SAFETY: the caller's sink, valid for the call.
    unsafe { ((*out).push)((*out).state, &raw const info) };
    status::OK
}

/// Answers only the layer, as after the last save, when the server has forgotten the guests.
unsafe extern "C" fn saved_data(plugin: PluginId, _player: Uuid, _out: *const ByteSink) -> Status {
    if plugin == LAYER {
        status::NOT_FOUND
    } else {
        status::INVALID_ARGUMENT
    }
}

static PLAYERS: soulshale_abi::players::Players = soulshale_abi::players::Players {
    send_message,
    client,
    saved_data,
    begin_lookup_profile: lookups::begin_lookup_profile,
    ..fake::f_players::TABLE
};

/// Stands for a text as the console shows it: `shown` before what it got.
unsafe extern "C" fn plain(_plugin: PluginId, shown: Text, out: *mut StrBuf) -> Status {
    write_str(out, &format!("shown {}", text(shown.text)))
}

static TRANSLATIONS: soulshale_abi::translations::Translations =
    soulshale_abi::translations::Translations {
        plain,
        ..fake::f_translations::TABLE
    };

unsafe extern "C" fn world_info(
    _plugin: PluginId,
    world: WorldHandle,
    out: *const ListSink<WorldInfo>,
) -> Status {
    // SAFETY: plain data, for which zero is valid.
    let mut info: WorldInfo = unsafe { core::mem::zeroed() };
    info.size = soulshale_abi::size_of::<WorldInfo>();
    info.world = world;
    if !host().unloaded.contains(&(world.index, world.generation)) {
        info.flags = world_flag::LOADED;
    }
    info.seed = 42;
    info.uid = Uuid::from_u128(9);
    // SAFETY: the caller's sink, valid for the call.
    unsafe { ((*out).push)((*out).state, &raw const info) };
    status::OK
}

static WORLDS: soulshale_abi::worlds::Worlds = soulshale_abi::worlds::Worlds {
    info: world_info,
    create: recent::create_world,
    generators: recent::generators,
    last_save: recent::last_save,
    ..fake::f_worlds::TABLE
};

unsafe extern "C" fn density_function(
    _plugin: PluginId,
    spec: *const DensityFunctionSpec,
) -> Status {
    // SAFETY: the caller's record.
    let spec = unsafe { *spec };
    host().densities.push((spec.create, spec.user as usize));
    status::OK
}

static SLOTS: soulshale_abi::slots::Slots = soulshale_abi::slots::Slots {
    density_function,
    ..fake::f_slots::TABLE
};

/// Creates an instance of the first density function for a world with the id 9; the key it
/// tells.
pub fn density_key() -> u64 {
    let (create, user) = host().densities[0];
    // SAFETY: plain data, for which zero is valid.
    let (mut world, mut out): (GenWorld, DensityInstance) = unsafe { core::mem::zeroed() };
    world.size = soulshale_abi::size_of::<GenWorld>();
    world.uid = Uuid::from_u128(9);
    out.size = soulshale_abi::size_of::<DensityInstance>();
    // SAFETY: the layer's callback and data; the records live for the call.
    let s = unsafe { create(user as *mut c_void, &raw const world, &raw mut out) };
    assert_eq!(s, status::OK, "the density function is created");
    out.key
}

/// The player Alex dies with two stacks to drop, level 3 after the respawn and the sound pitch
/// 1: the level, the pitch and the text of the death screen the handlers left.
pub fn player_death() -> (i32, f32, Option<String>) {
    let mut screen = None;
    let screen_message_out = text_out(&mut screen);
    let drops = [31, 32];
    // SAFETY: plain data and pointers, for which zero is valid.
    let mut e: PlayerDeathEvent = unsafe { core::mem::zeroed() };
    e.header.size = soulshale_abi::size_of::<PlayerDeathEvent>();
    e.header.kind = event::PLAYER_DEATH;
    e.player = Uuid::from_u128(7);
    e.drops = Items::new(&drops);
    e.new_level = 3;
    e.sound_pitch = 1.0;
    e.screen_message_out = &raw const screen_message_out;
    fire(&raw mut e.header);
    (e.new_level, e.sound_pitch, screen)
}

/// A block drops two items: which of them the handlers left.
pub fn block_drop() -> [u8; 2] {
    let mut add = [1, 1];
    let entities = [Uuid::from_u128(1), Uuid::from_u128(2)];
    // SAFETY: plain data and pointers, for which zero is valid.
    let mut e: BlockDropEvent = unsafe { core::mem::zeroed() };
    e.header.size = soulshale_abi::size_of::<BlockDropEvent>();
    e.header.kind = event::BLOCK_DROP;
    e.entities = Items::new(&entities);
    e.add = soulshale_abi::ItemsMut {
        ptr: add.as_mut_ptr(),
        len: add.len(),
    };
    fire(&raw mut e.header);
    add
}

/// Three blocks grow: the states they get and which of them the handlers keep.
pub fn growth_blocks() -> ([u32; 3], [u32; 3]) {
    let mut states = [1, 2, 3];
    let mut keep = [1, 1, 1];
    let blocks = [0, 1, 2].map(|y| BlockPos { x: 0, y, z: 0 });
    // SAFETY: plain data and pointers, for which zero is valid.
    let mut e: GrowthBlocksEvent = unsafe { core::mem::zeroed() };
    e.header.size = soulshale_abi::size_of::<GrowthBlocksEvent>();
    e.header.kind = event::GROWTH_BLOCKS;
    e.feature = Str::new("minecraft:oak");
    e.blocks = Items::new(&blocks);
    e.states = soulshale_abi::ItemsMut {
        ptr: states.as_mut_ptr(),
        len: states.len(),
    };
    e.keep = soulshale_abi::ItemsMut {
        ptr: keep.as_mut_ptr(),
        len: keep.len(),
    };
    fire(&raw mut e.header);
    (states, keep)
}

unsafe extern "C" fn to_snbt(_plugin: PluginId, stack: u64, out: *mut StrBuf) -> Status {
    write_str(out, &format!("{{id:\"minecraft:stone\",count:{stack}}}"))
}

/// The serverbound packets, by id.
const PACKETS: [&str; 4] = [
    "minecraft:chat",
    "minecraft:chat_command",
    "minecraft:set_creative_mode_slot",
    "minecraft:set_command_block",
];

unsafe extern "C" fn packet_name(
    _plugin: PluginId,
    _state: u32,
    _direction: u32,
    id: i32,
    out: *mut StrBuf,
) -> Status {
    match usize::try_from(id).ok().and_then(|id| PACKETS.get(id)) {
        Some(name) => write_str(out, name),
        None => status::NOT_FOUND,
    }
}

/// The value of a packet is what follows its id.
unsafe extern "C" fn decode_packet(
    _plugin: PluginId,
    _state: u32,
    _direction: u32,
    body: Bytes,
    _flags: u32,
    out: *const soulshale_abi::ByteSink,
) -> Status {
    // SAFETY: the caller's bytes and sink, valid for the call.
    unsafe {
        let value = body.as_slice().get(1..).unwrap_or_default();
        ((*out).write)((*out).state, Bytes::new(value));
    }
    status::OK
}

unsafe extern "C" fn listen_packets(
    plugin: PluginId,
    spec: *const soulshale_abi::network::PacketSpec,
    out: *mut u64,
) -> Status {
    // SAFETY: the caller's record and place.
    unsafe {
        LISTENERS.lock().unwrap().push((plugin, Listener(*spec)));
        *out = 1;
    }
    status::OK
}

struct Listener(soulshale_abi::network::PacketSpec);
// SAFETY: the layer's functions and data, which any thread may use.
unsafe impl Send for Listener {}

static LISTENERS: Mutex<Vec<(PluginId, Listener)>> = Mutex::new(Vec::new());

static NETWORK: soulshale_abi::network::Network = soulshale_abi::network::Network {
    packet_name,
    decode: decode_packet,
    subscribe: listen_packets,
    ..fake::f_network::TABLE
};

/// Shows a client's packet of `state` to the packet listeners of a plugin: what it is replaced
/// with.
#[allow(dead_code, reason = "not every test binary uses it")]
pub fn packet(plugin: PluginId, state: u32, body: &[u8]) -> Option<Vec<u8>> {
    use soulshale_abi::network::{PacketEvent, PacketOut, packet_direction};
    unsafe extern "C" fn set(state: *mut c_void, body: Bytes) -> Status {
        // SAFETY: `state` is the option below; the bytes are valid for the call.
        unsafe { *state.cast::<Option<Vec<u8>>>() = Some(body.as_slice().to_vec()) };
        status::OK
    }
    unsafe extern "C" fn insert(_: *mut c_void, _: u32, _: Bytes) -> Status {
        status::WRONG_PHASE
    }
    unsafe extern "C" fn transaction(_: *mut c_void, _: u32, _: *mut i32) -> Status {
        status::WRONG_PHASE
    }
    let mut replaced = None;
    let out = PacketOut {
        size: soulshale_abi::size_of::<PacketOut>(),
        state: (&raw mut replaced).cast(),
        set,
        insert,
        transaction,
    };
    let mut event = PacketEvent {
        size: soulshale_abi::size_of::<PacketEvent>(),
        direction: packet_direction::SERVERBOUND,
        state,
        id: i32::from(body[0]),
        cancelled: 0,
        flags: 0,
        protocol: 0,
        connection: 1,
        player: Uuid::from_u128(7),
        body: Bytes::new(body),
        out: &raw const out,
        address: Str::EMPTY,
    };
    let specs = LISTENERS.lock().unwrap();
    let specs: Vec<_> = specs
        .iter()
        .filter(|(p, s)| *p == plugin && s.0.state == state)
        .map(|(_, s)| s.0)
        .collect();
    for spec in specs {
        // SAFETY: the layer's listener and its data; the event is valid for the call.
        let code = unsafe { (spec.run)(spec.user, world(0), &raw mut event) };
        assert_eq!(code, status::OK);
    }
    replaced
}

static ITEMS: soulshale_abi::items::Items = soulshale_abi::items::Items {
    to_snbt,
    ..fake::f_items::TABLE
};

/// The files of the structure templates guests loaded; a handle is the place in it plus one.
static TEMPLATES: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

unsafe extern "C" fn load_template(
    _plugin: PluginId,
    nbt: soulshale_abi::Bytes,
    out: *mut u64,
) -> Status {
    let mut all = TEMPLATES.lock().unwrap();
    // SAFETY: the caller's bytes and result, valid for the call.
    unsafe {
        all.push(nbt.as_slice().to_vec());
        *out = all.len() as u64;
    }
    status::OK
}

unsafe extern "C" fn save_template(
    _plugin: PluginId,
    template: u64,
    out: *const soulshale_abi::ByteSink,
) -> Status {
    let all = TEMPLATES.lock().unwrap();
    let file = &all[usize::try_from(template).unwrap() - 1];
    // SAFETY: the caller's sink, valid for the call.
    unsafe { ((*out).write)((*out).state, soulshale_abi::Bytes::new(file)) };
    status::OK
}

static STRUCTURES: soulshale_abi::structures::Structures = soulshale_abi::structures::Structures {
    load: load_template,
    save: save_template,
    ..fake::f_structures::TABLE
};

unsafe extern "C" fn send_form(_: PluginId, _: Uuid, _: Str, out: *mut u32) -> Status {
    let mut h = host();
    h.next += 1;
    // SAFETY: the caller's place.
    unsafe { *out = u32::try_from(h.next).unwrap() };
    status::OK
}

static BEDROCK: soulshale_abi::bedrock::Bedrock = soulshale_abi::bedrock::Bedrock {
    send_form,
    ..fake::f_bedrock::TABLE
};

/// The player Alex answers the form `form`.
pub fn answer_form(form: u32) {
    let mut e = FormResponseEvent {
        header: EventHeader {
            size: soulshale_abi::size_of::<FormResponseEvent>(),
            kind: event::BEDROCK_FORM_RESPONSE,
            cancelled: 0,
        },
        player: Uuid::from_u128(7),
        form,
        closed: 0,
        data: Str::new("[1]"),
    };
    fire(&raw mut e.header);
}

/// Runs `/wasm <args>` as a player (its replies land in `messages`) and answers its result.
pub fn wasm_command(command: u32, args: &[(&str, &str)]) -> i32 {
    run_command(LAYER, command, "wasm", args)
}

/// Runs the command numbered `command` of the first command tree `plugin` added, as a player
/// (its replies land in `messages`), and answers its result.
pub fn run_command(plugin: PluginId, command: u32, line: &str, args: &[(&str, &str)]) -> i32 {
    let size = soulshale_abi::size_of::<Sender>();
    let player = soulshale_abi::commands::sender::PLAYER;
    let no = soulshale_abi::commands::typed::NO;
    run_command_as((size, player, no), plugin, command, line, args)
}

/// [`run_command`] for a sender's record with this size, kind and `typed`.
pub fn run_command_as(
    (size, kind, typed): (u32, u32, u32),
    plugin: PluginId,
    command: u32,
    line: &str,
    args: &[(&str, &str)],
) -> i32 {
    let cmd = host()
        .commands
        .iter()
        .find(|c| c.plugin == plugin)
        .cloned()
        .expect("the plugin added a command");
    let sender = Sender {
        size,
        kind,
        entity: Uuid::from_u128(7),
        world: WorldHandle {
            index: 0,
            generation: 1,
        },
        pos: Vec3 {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        },
        answer: 0,
        typed,
    };
    execute(&cmd, global(), &raw const sender, command, line, args).1
}

/// Runs the command numbered `command` of `cmd`; its status and result.
fn execute(
    cmd: &Cmd,
    ctx: Ctx,
    sender: *const Sender,
    command: u32,
    line: &str,
    args: &[(&str, &str)],
) -> (Status, i32) {
    let args: Vec<CommandArg> = args
        .iter()
        .map(|(name, value)| CommandArg {
            size: soulshale_abi::size_of::<CommandArg>(),
            name: Str::new(name),
            kind: 0,
            integer: 0,
            number: 0.0,
            text: Str::new(value),
            pos: BlockPos { x: 0, y: 0, z: 0 },
            vec: Vec3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            entities: Items::new(&[]),
        })
        .collect();
    let inv = CommandInvocation {
        size: soulshale_abi::size_of::<CommandInvocation>(),
        command,
        sender,
        line: Str::new(line),
        args: Items::new(&args),
    };
    let mut result = 0i32;
    // SAFETY: the layer's command; the records live for the call.
    let code = unsafe { (cmd.spec.execute)(cmd.spec.user, ctx, &raw const inv, &raw mut result) };
    (code, result)
}

unsafe extern "C" fn push_text(state: *mut c_void, item: *const Str) {
    // SAFETY: `state` is the list of `suggest`, `item` valid for the call.
    unsafe { (*state.cast::<Vec<String>>()).push(text(*item)) };
}

/// Asks suggestion provider `provider` of a command for `typed` in no world:
/// where the suggestions begin, and the suggestions.
pub fn suggest(cmd: &Cmd, provider: u32, typed: &str) -> (u32, Vec<String>) {
    let (s, start, _, list) = ask_suggestions(cmd, provider, typed);
    assert_eq!(s, status::OK);
    (start, list)
}

/// [`suggest`] with the provider's status and whether it wants all suggestions shown.
pub fn ask_suggestions(cmd: &Cmd, provider: u32, typed: &str) -> (Status, u32, bool, Vec<String>) {
    let sender = Sender {
        size: soulshale_abi::size_of::<Sender>(),
        kind: soulshale_abi::commands::sender::PLAYER,
        entity: Uuid::from_u128(7),
        world: WorldHandle {
            index: 0,
            generation: 1,
        },
        pos: Vec3 {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        },
        answer: 0,
        typed: soulshale_abi::commands::typed::NO,
    };
    let (mut start, mut show_all) = (0u32, 0u32);
    let request = soulshale_abi::commands::SuggestRequest {
        size: soulshale_abi::size_of::<soulshale_abi::commands::SuggestRequest>(),
        provider,
        sender: &raw const sender,
        remaining: Str::new(typed),
        args: Items::new(&[]),
        has_rotation: 0,
        yaw: 0.0,
        pitch: 0.0,
        start: &raw mut start,
        show_all: &raw mut show_all,
    };
    let mut list: Vec<String> = Vec::new();
    let sink = soulshale_abi::ListSink::<Str> {
        size: soulshale_abi::size_of::<soulshale_abi::ListSink<Str>>(),
        state: core::ptr::from_mut(&mut list).cast(),
        push: push_text,
    };
    let run = cmd.spec.suggest.expect("the command has providers");
    // SAFETY: the layer's function and data; the records live for the call.
    let s = unsafe {
        run(
            cmd.spec.user,
            core::ptr::null_mut(),
            &raw const request,
            &raw const sink,
        )
    };
    (s, start, show_all != 0, list)
}

// ---- the layer and the guests ----

/// The root of this repository.
pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Builds the guest packages for `wasm32-wasip2` (release) and answers their components;
/// `SOULSHALE_WASM_GUESTS` names a folder of prebuilt ones instead.
pub fn build_guests(packages: &[&str]) -> Vec<PathBuf> {
    // Prebuilt guests (a benchmark on a machine without the toolchain).
    if let Some(dir) = std::env::var_os("SOULSHALE_WASM_GUESTS") {
        return packages
            .iter()
            .map(|p| PathBuf::from(&dir).join(format!("{}.wasm", p.replace('-', "_"))))
            .collect();
    }
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| repo().join("target"), PathBuf::from)
        .join("guest-tests");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command
        .current_dir(repo())
        .args([
            "build",
            "-q",
            "--release",
            "--target",
            "wasm32-wasip2",
            "--target-dir",
        ])
        .arg(&target);
    for p in packages {
        command.args(["-p", p]);
    }
    assert!(
        command.status().expect("run cargo").success(),
        "building the guests failed"
    );
    packages
        .iter()
        .map(|p| {
            target
                .join("wasm32-wasip2/release")
                .join(format!("{}.wasm", p.replace('-', "_")))
        })
        .collect()
}

/// The package of the layer.
const LAYER_PACKAGE: &str = "soulshale-wasm";

/// Builds a native library of this repository into a target folder of its own (the test itself
/// runs from the workspace's), without debug information: the host loads libraries of at most
/// 512 MiB. `SOULSHALE_WASM_LAYER` names a layer built before instead of this repository's.
pub fn native_library(package: &str) -> PathBuf {
    if let Some(layer) =
        std::env::var_os("SOULSHALE_WASM_LAYER").filter(|_| package == LAYER_PACKAGE)
    {
        return PathBuf::from(layer);
    }
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| repo().join("target"), PathBuf::from)
        .join("layer-tests");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let built = Command::new(cargo)
        .current_dir(repo())
        .env("CARGO_PROFILE_DEV_DEBUG", "0")
        .args(["build", "-q", "-p", package, "--target-dir"])
        .arg(&target)
        .status()
        .expect("run cargo")
        .success();
    assert!(built, "building {package} failed");
    let library = soulshale_plugin_host::loader::library_file(&package.replace('-', "_"));
    target.join("debug").join(library)
}

/// Puts the layer into `plugins`, a server's plugin folder.
pub fn install_layer(plugins: &Path) {
    let package = plugins.join("wasm-layer");
    std::fs::create_dir_all(plugins.join("wasm")).unwrap();
    let manifest = std::fs::read_to_string(repo().join("package/plugin.toml")).unwrap();
    install_native(&package, &manifest, LAYER_PACKAGE);
}

/// Puts the native plugin `built` with its `plugin.toml` into the folder `package`.
pub fn install_native(package: &Path, manifest: &str, built: &str) {
    let library = native_library(built);
    std::fs::create_dir_all(package).unwrap();
    std::fs::write(package.join("plugin.toml"), manifest).unwrap();
    std::fs::copy(&library, package.join(library.file_name().unwrap())).unwrap();
}

/// A fresh folder of this process.
pub fn fresh(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("soulshale-wasm-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A fresh `plugins/wasm/` for this test process.
pub fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("soulshale-wasm-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    host().dir.clone_from(&dir);
    dir
}

/// Packs a component as `<dir>/<id>.wasm` with a manifest of its imports (safe
/// capabilities, plus `extra`), and lets `edit` change the manifest.
pub fn install(
    dir: &Path,
    component: &Path,
    id: &str,
    extra: &[&str],
    edit: impl FnOnce(&mut soulshale_wasm_manifest::Manifest),
) -> PathBuf {
    let bytes = std::fs::read(component).unwrap();
    let read = soulshale_wasm_manifest::read(&bytes).unwrap();
    let api = soulshale_wasm_manifest::api(&read.imports);
    let mut permissions = soulshale_wasm_manifest::safe_capabilities(&api);
    permissions.extend(extra.iter().map(|s| (*s).to_owned()));
    let mut manifest = soulshale_wasm_manifest::Manifest {
        id: id.to_owned(),
        name: id.to_owned(),
        version: "1.0.0".to_owned(),
        api,
        permissions,
        ..Default::default()
    };
    edit(&mut manifest);
    let packed = soulshale_wasm_manifest::write(&bytes, &manifest).unwrap();
    let file = dir.join(format!("{id}.wasm"));
    std::fs::write(&file, packed).unwrap();
    file
}

/// The dangerous capabilities an example needs on purpose, by its folder in `examples/`. Every
/// other example has to load and run without a grant.
const EXAMPLE_GRANTS: &[(&str, &[&str])] = &[];

/// The manifest `soulshale-wasm pack` writes into the component of `examples/<name>`.
pub fn example_manifest(name: &str, component: &[u8]) -> soulshale_wasm_manifest::Manifest {
    let example = repo().join("examples").join(name);
    let text = std::fs::read_to_string(example.join("wasm-plugin.toml")).unwrap();
    let mut manifest = soulshale_wasm_manifest::Manifest::parse(&text).unwrap();
    let read = soulshale_wasm_manifest::read(component).unwrap();
    manifest.api = soulshale_wasm_manifest::api(&read.imports);
    if manifest.permissions.is_empty() {
        manifest.permissions = soulshale_wasm_manifest::safe_capabilities(&manifest.api);
    }
    manifest
}

/// Packs the component of `examples/<name>` into `dir` with the example's own manifest, writes
/// the grants it needs on purpose and answers its id.
pub fn install_example(dir: &Path, component: &Path, name: &str) -> String {
    let bytes = std::fs::read(component).unwrap();
    let manifest = example_manifest(name, &bytes);
    let packed = soulshale_wasm_manifest::write(&bytes, &manifest).unwrap();
    std::fs::write(dir.join(format!("{}.wasm", manifest.id)), packed).unwrap();
    if let Some((_, grants)) = EXAMPLE_GRANTS.iter().find(|(n, _)| *n == name) {
        let grants = format!("[grants]\n{} = {grants:?}\n", manifest.id);
        std::fs::write(dir.join("permissions.toml"), grants).unwrap();
    }
    manifest.id
}

/// Fails when the layer asked the owner for a grant in one of the lines `log`.
pub fn no_grant_asked<'a>(name: &str, log: impl IntoIterator<Item = &'a str>) {
    let asked = log.into_iter().find(|l| l.contains("/wasm grant"));
    assert!(
        asked.is_none(),
        "examples/{name} needs a grant it does not name in EXAMPLE_GRANTS: {asked:?}"
    );
}

/// Checks that the example `name` with the id `id` is loaded and enabled without a grant.
pub fn example_runs(name: &str, id: &str) -> Child {
    let log = host().log.clone();
    no_grant_asked(name, log.iter().map(|(_, _, m)| m.as_str()));
    let plugin = child(id).unwrap_or_else(|| panic!("examples/{name} does not load: {log:?}"));
    assert_eq!(plugin.state, soulshale_abi::hosting::child_state::ENABLED);
    plugin
}

/// Loads the layer (its `load` loads the guests of the folder) and enables it.
pub fn start() {
    // SAFETY: the layer's entry point.
    let info = unsafe { &*soulshale_wasm::soulshale_plugin_abi() };
    // SAFETY: the fake host's root table lives for the process.
    let s = unsafe { (info.load)(&raw const ROOT, LAYER) };
    assert_eq!(s, status::OK, "the layer loads");
    // SAFETY: a global context.
    let s = unsafe { (info.enable)(global()) };
    assert_eq!(s, status::OK, "the layer enables");
}

/// Disables the layer.
pub fn stop() {
    // SAFETY: the layer's entry point.
    let info = unsafe { &*soulshale_wasm::soulshale_plugin_abi() };
    // SAFETY: a global context.
    let _ = unsafe { (info.disable)(global()) };
}

/// The child of a guest id (the newest).
pub fn child(id: &str) -> Option<Child> {
    host().children.iter().rev().find(|c| c.name == id).cloned()
}

/// Whether the log has a line containing `needle`.
pub fn logged(needle: &str) -> bool {
    host().log.iter().any(|(_, _, m)| m.contains(needle))
}

/// The lines a guest wrote to its `result.txt`.
pub fn results(dir: &Path, id: &str) -> Vec<String> {
    std::fs::read_to_string(dir.join(id).join("result.txt"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

// ---- the SDKs of other languages ----

/// Whether `tool` runs (asked for its version with `arg`); a missing one skips the test, or
/// fails it in CI.
pub fn toolchain(tool: &str, arg: &str) -> bool {
    let found = std::process::Command::new(tool)
        .arg(arg)
        .output()
        .is_ok_and(|o| o.status.success());
    if !found {
        assert!(
            std::env::var("SOULSHALE_SDK_TESTS").as_deref() != Ok("require"),
            "{tool} is missing"
        );
        eprintln!("skipped: {tool} is missing");
    }
    found
}

/// Builds the example `examples/<name>` (`source` in it) with its SDK's build script, installs
/// and starts it, and checks what it does without a grant: its log line, its greeting when a player joins,
/// its reply to `/hello` and the functions it offers.
pub fn run_example(script: &str, name: &str, source: &str, language: &str) {
    let dir = folder(name);
    let out = dir.join(format!("{name}.build.wasm"));
    let status = std::process::Command::new(repo().join(script))
        .arg(repo().join("examples").join(name).join(source))
        .arg(&out)
        .status()
        .unwrap();
    assert!(status.success(), "the {language} example builds");
    let id = install_example(&dir, &out, name);
    std::fs::remove_file(&out).unwrap();
    start();
    let plugin = example_runs(name, &id);
    assert!(logged(&format!("hello from {language}")));
    join(global());
    assert!(
        host()
            .messages
            .iter()
            .any(|m| m.contains(&format!("Hello from {language} in WebAssembly, Alex!"))),
        "it greets a player who joins"
    );
    assert_eq!(run_command(plugin.id, 1, "hello", &[]), 1);
    let reply = format!("{{\"text\":\"Hello from {language}!\",\"color\":\"gold\"}}");
    assert!(host().messages.contains(&reply), "/hello replies");
    // The console gets the text as the server shows it.
    let console = (
        soulshale_abi::size_of::<Sender>(),
        soulshale_abi::commands::sender::CONSOLE,
        soulshale_abi::commands::typed::YES,
    );
    assert_eq!(run_command_as(console, plugin.id, 1, "hello", &[]), 1);
    let line = format!("shown {reply}");
    assert!(
        host().log.iter().any(|(_, _, m)| *m == line),
        "/hello replies to the console"
    );
    calls::example_offers(&id, &format!("Hello from {language} in WebAssembly, Alex!"));
    example_runs(name, &id);
    stop();
}
