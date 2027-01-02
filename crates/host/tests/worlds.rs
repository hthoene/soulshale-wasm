//! WebAssembly plugins that call into a world, or fire an event another plugin gets, while
//! other threads wait for them: two worlds that tick at once, a serialized native plugin, a
//! thread that borrowed the world. A real plugin host and the layer as the server loads it. Every
//! test puts the threads into the order that leaves each waiting for the other: all calls are
//! made, and no thread hangs.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::missing_panics_doc,
    reason = "a test: a failed step fails it"
)]

mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Barrier, Mutex, PoisonError, Weak};
use std::time::Duration;

use soulshale_abi::chunks::{ChunkHold, chunk_hold};
use soulshale_abi::events::{event, portal_kind};
use soulshale_abi::{BlockPos, BlockState, Uuid, WorldHandle};
use soulshale_handover::Slot;
use soulshale_plugin_host::api::{self, Caller, Owned, Result, Subject, World};
use soulshale_plugin_host::{
    Arg, ArgValue, ChunkRequest, GameEvent, GlobalWorlds, Handover, NoWorlds, Nodes, PluginHost,
    Sender, ServerHost, Settings, Standing, WorldCreator, WorldTask,
};

/// The worlds, each ticked by a thread of its own.
const FIRST: u32 = 3;
const SECOND: u32 = 4;

/// The events: each plugin listens to one.
const ONE: u32 = event::BLOCK_IGNITE;
const TWO: u32 = event::BLOCK_BURN;
const NATIVE: u32 = event::BLOCK_FERTILIZE;

/// Longer than every wait that ends.
const HANGS: Duration = Duration::from_secs(20);

/// What the server and its plugins log.
struct Log(Mutex<Vec<String>>);

static LOG: Log = Log(Mutex::new(Vec::new()));

impl log::Log for Log {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        let line = record.args().to_string();
        eprintln!("{line}");
        self.0.lock().unwrap().push(line);
    }

    fn flush(&self) {}
}

/// Whether an event was cancelled because its plugin could not decide it.
fn refused() -> bool {
    let log = LOG.0.lock().unwrap();
    log.iter().any(|l| l.contains("could not decide it"))
}

struct Views;

impl soulshale_handover::Lend for Views {
    type World<'a> = dyn World + 'a;
}

/// What a block write stands for, by its x.
type Hook = Box<dyn Fn(&mut dyn World) + Send + Sync>;

/// A server of two worlds.
struct Server {
    slots: [(u32, Slot<Views>); 2],
    hooks: HashMap<i32, Hook>,
    reads: AtomicU32,
    /// The host, which owns this server.
    host: Weak<PluginHost>,
}

/// A world in its step.
struct Step<'a>(u32, &'a Server);

fn handle(index: u32) -> WorldHandle {
    WorldHandle {
        index,
        generation: 1,
    }
}

impl Owned for Step<'_> {
    fn handle(&self) -> WorldHandle {
        handle(self.0)
    }

    fn owns(&self, subject: &Subject) -> bool {
        matches!(*subject, Subject::World(w) | Subject::Block(w, _) if w.index == self.0)
    }
}

impl api::BlocksRead for Step<'_> {
    fn get(&self, _: WorldHandle, _: BlockPos) -> Result<BlockState> {
        self.1.reads.fetch_add(1, Ordering::Relaxed);
        Ok(1)
    }
}

impl api::BlocksWrite for Step<'_> {
    fn set(&mut self, _: WorldHandle, at: BlockPos, _: BlockState, _: u32) -> Result<bool> {
        let server = self.1;
        server.hooks[&at.x](self);
        Ok(true)
    }
}

/// Two plugins of the layer and a native one hold a chunk each.
impl api::ChunksRead for Step<'_> {
    fn holds(&self, _: WorldHandle, out: &mut dyn FnMut(&ChunkHold)) -> Result<()> {
        for plugin in ["one", "portal", "native"] {
            out(&ChunkHold {
                size: soulshale_abi::size_of::<ChunkHold>(),
                kind: chunk_hold::PLUGIN,
                plugin: soulshale_abi::Str::new(plugin),
                chunks: 1,
            });
        }
        Ok(())
    }
}

macro_rules! nothing {
    ($t:ty: $($name:ident)*) => { $(impl api::$name for $t {})* };
}

nothing!(Step<'_>: AdvancementsRead AiRead AiWrite BossBarsRead BossBarsWrite
    ChunksWrite CommandsWrite EntitiesRead EntitiesWrite InventoriesRead InventoriesWrite
    MenuTargetsRead MenuTargetsWrite MenuStorageWrite LootRead PlayersRead PlayersWrite RaidsRead
    RaidsWrite FakePlayersWorld RecipesRead RecipesWrite StructuresRead StructuresWrite WorldsRead
    WorldgenRead WorldsWrite);
nothing!(Server: AdvancementsGlobal AiGlobal BackupsGlobal BedrockGlobal BlocksGlobal BossBarsGlobal
    ChunksGlobal
    ClientGlobal DataGlobal HostingGlobal InventoriesGlobal MenuStorageGlobal
    ItemsGlobal MapsGlobal NetworkGlobal PlayersGlobal RecipesGlobal SchedulerGlobal
    ScoreboardGlobal ServerGlobal EntitiesGlobal StructuresGlobal TranslationsGlobal
    TrimGlobal);

impl api::CommandsGlobal for Server {
    fn grant(
        &self,
        caller: &Caller<'_>,
        player: Uuid,
        node: &str,
        value: bool,
        _: u32,
    ) -> Result<u64> {
        let host = self.host.upgrade().expect("the host runs");
        host.grant_permissions(caller, player.to_u128(), Nodes::new(&[node])?, value, None)
    }
}

impl api::WorldsGlobal for Server {
    fn list(&self, _: &Caller<'_>, out: &mut dyn FnMut(&WorldHandle)) -> Result<()> {
        self.slots.iter().for_each(|(i, _)| out(&handle(*i)));
        Ok(())
    }
}

impl api::WorldHandles for Server {
    fn current_handle(&self, index: u32) -> Option<WorldHandle> {
        self.slots
            .iter()
            .any(|(i, _)| *i == index)
            .then(|| handle(index))
    }
}

impl Server {
    fn slot(&self, index: u32) -> &Slot<Views> {
        let found = self.slots.iter().find(|(i, _)| *i == index);
        &found.expect("one of the two worlds").1
    }
}

impl Handover for Server {
    fn with_world(
        &self,
        index: u32,
        whole: bool,
        f: &mut dyn FnMut(&mut dyn World, bool),
    ) -> std::result::Result<(), soulshale_handover::Refused> {
        self.slot(index).call(whole, |world, lent| f(world, lent))
    }

    fn entity_world(&self, _: u128) -> Option<u32> {
        None
    }

    fn worlds(&self, out: &mut dyn FnMut(u32)) {
        self.slots.iter().for_each(|(i, _)| out(*i));
    }

    fn hold(&self, world: &mut dyn World, f: &mut dyn FnMut()) {
        self.slot(world.handle().index).hold(world, false, f);
    }
}

impl ServerHost for Server {
    fn spawn_background(&self, f: Box<dyn FnOnce() + Send>) {
        std::thread::spawn(f);
    }

    fn shutdown(&self, _: &str) {}

    fn run_on_world(&self, _: u32, _: WorldTask) -> bool {
        false
    }

    fn plugin_disabled(&self, _: &str, _: u32) {}

    fn standing(&self, _: u128) -> Standing {
        Standing::default()
    }

    fn player_world(&self, _: u128) -> Option<u32> {
        None
    }

    fn handover(&self) -> Option<&dyn Handover> {
        Some(self)
    }

    fn request_chunk(&self, _: ChunkRequest<'_>) -> std::result::Result<(), soulshale_abi::Status> {
        Ok(())
    }
}

/// Both worlds, borrowed for the plugins between two ticks.
struct Lent<'a> {
    host: &'a PluginHost,
    server: &'a Server,
    /// The saved worlds, and whether the save waited for the disk.
    saves: Vec<(u32, bool)>,
}

impl GlobalWorlds for Lent<'_> {
    fn lend(&mut self) {}

    fn with_world(
        &mut self,
        world: u32,
        f: &mut dyn FnMut(&mut dyn World) -> soulshale_abi::Status,
    ) -> soulshale_abi::Status {
        f(&mut Step(world, self.server))
    }

    /// Tells the plugins as the server does.
    fn save_now(&mut self, world: WorldHandle, flush: bool) -> Result<()> {
        let mut event = GameEvent {
            kind: event::WORLD_SAVE,
            world: world.index,
            ..GameEvent::default()
        };
        self.host
            .game_event(Some(&mut Step(world.index, self.server)), &mut event);
        self.saves.push((world.index, flush));
        Ok(())
    }

    fn open_world(&mut self, _: &WorldCreator<'_>, _: bool) -> Result<u32> {
        Err(api::Error::unsupported())
    }

    fn entity_world(&mut self, _: u128) -> Option<u32> {
        None
    }

    fn hold(&mut self, f: &mut dyn FnMut()) {
        let [(first, a), (second, b)] = &self.server.slots;
        a.hold(&mut Step(*first, self.server), true, || {
            b.hold(&mut Step(*second, self.server), true, f);
        });
    }
}

/// Fires the event `kind` of the block `at` in `world`; whether it was cancelled.
fn fire(host: &PluginHost, world: &mut dyn World, kind: u32, at: [i32; 3]) -> bool {
    fire_with(host, world, kind, 0, at)
}

/// [`fire`] of an event with a `cause`.
fn fire_with(
    host: &PluginHost,
    world: &mut dyn World,
    kind: u32,
    cause: u32,
    at: [i32; 3],
) -> bool {
    let mut event = GameEvent {
        kind,
        cause,
        world: world.handle().index,
        pos: at,
        ..GameEvent::default()
    };
    assert!(host.game_event(Some(world), &mut event), "a plugin listens");
    event.cancelled
}

/// The plugins `one` and `two` in the layer and a native, serialized one, on a server whose
/// block writes do `hooks`. In the layer also two that listen to `PORTAL_CREATE`: `portal` and
/// `old-portal`, which is built for `soulshale.events` 76; they may not read the list of plugins.
struct Running {
    host: Arc<PluginHost>,
    server: Arc<Server>,
    /// How many of the `threads` are done.
    done: Arc<AtomicUsize>,
    threads: usize,
}

impl Clone for Running {
    fn clone(&self) -> Running {
        Running {
            host: Arc::clone(&self.host),
            server: Arc::clone(&self.server),
            done: Arc::clone(&self.done),
            threads: self.threads,
        }
    }
}

/// The tests run one after another: they share the log.
static HOSTS: Mutex<()> = Mutex::new(());

type Hooks = Box<dyn FnOnce(Arc<PluginHost>) -> HashMap<i32, Hook>>;

fn start(name: &str, threads: usize, hooks: Hooks) -> Running {
    if log::set_logger(&LOG).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
    LOG.0.lock().unwrap().clear();
    let plugins = common::fresh(name);
    common::install_layer(&plugins);
    let config = |dir: std::path::PathBuf, event: &str| {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.toml"), format!("event = \"{event}\"\n")).unwrap();
    };
    let package = "soulshale-wasm-test-worlds";
    let guest = &common::build_guests(&[package])[0];
    let wasm = plugins.join("wasm");
    for (id, event) in [("one", "ignite"), ("two", "burn")] {
        common::install(&wasm, guest, id, &[], |_| {});
        config(wasm.join(id), event);
    }
    for (id, minor) in [("portal", None), ("old-portal", Some(76))] {
        common::install(&wasm, guest, id, &[], |m| {
            let events = m.api.get_mut("soulshale.events").expect("it listens");
            *events = minor.unwrap_or(*events);
            m.permissions.retain(|p| p != "lifecycle");
        });
        config(wasm.join(id), "portal");
    }
    let manifest = "id = \"native\"\nname = \"Native\"\nversion = \"1.0.0\"\napi = \"1.0\"\n\
                    library = \"soulshale_wasm_test_worlds\"\nthreading = \"serialized\"\n";
    common::install_native(&plugins.join("native-plugin"), manifest, package);
    config(plugins.join("native"), "fertilize");
    let host = Arc::new(PluginHost::load(
        &plugins,
        Settings {
            enabled: true,
            data_version: 1,
            ..Settings::default()
        },
    ));
    let server = Arc::new(Server {
        slots: [FIRST, SECOND].map(|w| (w, Slot::new("world"))),
        hooks: hooks(Arc::clone(&host)),
        host: Arc::downgrade(&host),
        reads: AtomicU32::new(0),
    });
    host.set_server(Arc::clone(&server) as Arc<dyn ServerHost>);
    host.enable_all(&mut NoWorlds);
    let loaded = host.plugins();
    for id in ["one", "two", "portal", "old-portal", "native"] {
        assert!(loaded.iter().any(|p| p == id), "{id} runs: {loaded:?}");
    }
    Running {
        host,
        server,
        done: Arc::default(),
        threads,
    }
}

impl Running {
    /// The thread of a world: a step that does `f`, then steps that serve the other threads
    /// until all are done.
    fn tick(&self, index: u32, f: impl FnOnce(&PluginHost, &mut dyn World)) {
        let slot = self.server.slot(index);
        let _owned = slot.own();
        let mut step = Step(index, &self.server);
        f(&self.host, &mut step);
        self.done.fetch_add(1, Ordering::SeqCst);
        while self.done.load(Ordering::SeqCst) < self.threads {
            slot.serve(&mut step, false);
            std::thread::yield_now();
        }
    }

    /// Runs `threads` and fails when one hangs; the hanging ones stay behind.
    fn run(&self, threads: Vec<Box<dyn FnOnce(Running) + Send>>) {
        assert_eq!(threads.len(), self.threads);
        let (tell, told) = channel();
        for f in threads {
            let (me, tell) = (self.clone(), tell.clone());
            std::thread::spawn(move || {
                f(me);
                let _ = tell.send(());
            });
        }
        drop(tell);
        for _ in 0..self.threads {
            let ended = told.recv_timeout(HANGS);
            assert!(ended.is_ok(), "the threads wait for each other: {ended:?}");
        }
        self.host.disable_all(&mut NoWorlds);
    }
}

/// A plugin's handler in the first world reads the second one while that world's step fires an
/// event another plugin of the layer (or the same) cancels.
#[test]
fn a_handler_reaches_a_world_whose_step_calls_a_plugin() {
    let _one = HOSTS.lock().unwrap_or_else(PoisonError::into_inner);
    for (name, plugin) in [("worlds-other", TWO), ("worlds-same", ONE)] {
        let inside = Arc::new(Barrier::new(2));
        let meet = Arc::clone(&inside);
        let hooks: Hooks = Box::new(move |_| {
            let meet: Hook = Box::new(move |_| {
                meet.wait();
            });
            HashMap::from([(1, meet)])
        });
        let running = start(name, 2, hooks);
        running.run(vec![
            Box::new(|me| {
                me.tick(FIRST, |host, world| {
                    fire(host, world, ONE, [1, 0, SECOND.cast_signed()]);
                });
            }),
            Box::new(move |me| {
                me.tick(SECOND, |host, world| {
                    inside.wait();
                    assert!(fire(host, world, plugin, [0, 1, 0]), "its handler ran");
                });
            }),
        ]);
        assert_eq!(running.server.reads.load(Ordering::Relaxed), 1);
        assert!(!refused(), "both handlers ran");
    }
}

/// A native plugin's handler fires an event of a plugin of the layer while that one's handler
/// in the other world fires an event of the native plugin.
/// Neither can run nested in itself, so one of the events cannot be decided: it is cancelled.
#[test]
fn a_native_and_a_wasm_plugin_call_each_other_in_two_worlds() {
    let _one = HOSTS.lock().unwrap_or_else(PoisonError::into_inner);
    let cancelled = Arc::new(AtomicUsize::new(0));
    let inside = Arc::new(Barrier::new(2));
    let count = Arc::clone(&cancelled);
    let hooks: Hooks = Box::new(move |host| {
        let calls = [(2, ONE), (3, NATIVE)].map(|(x, plugin)| {
            let host = Arc::downgrade(&host);
            let (inside, count) = (Arc::clone(&inside), Arc::clone(&count));
            let hook: Hook = Box::new(move |world| {
                inside.wait();
                let host = host.upgrade().unwrap();
                if fire(&host, world, plugin, [0, 1, 0]) {
                    count.fetch_add(1, Ordering::SeqCst);
                }
            });
            (x, hook)
        });
        HashMap::from(calls)
    });
    let running = start("worlds-native", 2, hooks);
    running.run(vec![
        Box::new(|me| {
            me.tick(FIRST, |host, world| {
                fire(host, world, NATIVE, [2, 0, 0]);
            });
        }),
        Box::new(|me| {
            me.tick(SECOND, |host, world| {
                fire(host, world, ONE, [3, 0, 0]);
            });
        }),
    ]);
    let cancelled = cancelled.load(Ordering::SeqCst);
    assert_eq!(cancelled, 2, "an event was let through");
}

/// A thread borrows the first world while a plugin's handler there waits for the second one, and
/// fires an event in it. Another plugin decides that event; the one whose handler waits cannot,
/// so its event is cancelled, never let through.
#[test]
fn a_borrowed_world_calls_a_plugin_while_its_owner_is_in_one() {
    let _one = HOSTS.lock().unwrap_or_else(PoisonError::into_inner);
    for (name, plugin, decides) in [("borrow-other", TWO, true), ("borrow-same", ONE, false)] {
        let running = start(name, 3, Box::new(|_| HashMap::new()));
        let borrowed = Arc::new(Barrier::new(2));
        let lent = Arc::clone(&borrowed);
        let cancelled = Arc::new(AtomicBool::new(false));
        let saw = Arc::clone(&cancelled);
        running.run(vec![
            Box::new(|me| {
                me.tick(FIRST, |host, world| {
                    fire(host, world, ONE, [0, 0, SECOND.cast_signed()]);
                });
            }),
            // The second world serves the handler only when the first one is borrowed.
            Box::new(move |me| {
                me.tick(SECOND, |_, _| {
                    borrowed.wait();
                });
            }),
            Box::new(move |me| {
                let mut fires = |world: &mut dyn World, _: bool| {
                    lent.wait();
                    saw.store(fire(&me.host, world, plugin, [0, 1, 0]), Ordering::SeqCst);
                };
                assert!(me.server.with_world(FIRST, false, &mut fires).is_ok());
                me.done.fetch_add(1, Ordering::SeqCst);
            }),
        ]);
        assert!(
            cancelled.load(Ordering::SeqCst),
            "the event was let through"
        );
        assert_eq!(running.server.reads.load(Ordering::Relaxed), 1);
        assert_eq!(!refused(), decides, "{name}");
    }
}

/// The background task of a plugin changes the first world, where another plugin gets an event
/// from that. Meanwhile a tick waits for the plugin of the task: it does not keep the other one,
/// so both events are decided.
#[test]
fn a_background_task_calls_a_plugin_while_a_tick_waits_for_its_own() {
    let _one = HOSTS.lock().unwrap_or_else(PoisonError::into_inner);
    let decided = Arc::new(AtomicBool::new(false));
    let inside = Arc::new(Barrier::new(2));
    let (saw, meet) = (Arc::clone(&decided), Arc::clone(&inside));
    let hooks: Hooks = Box::new(move |host| {
        let host = Arc::downgrade(&host);
        let hook: Hook = Box::new(move |world| {
            meet.wait();
            // The tick of the second world waits for the plugin by now.
            std::thread::sleep(Duration::from_millis(50));
            let host = host.upgrade().unwrap();
            saw.store(fire(&host, world, TWO, [0, 1, 0]), Ordering::SeqCst);
        });
        HashMap::from([(9, hook)])
    });
    let running = start("task", 2, hooks);
    running.run(vec![
        Box::new(|me| {
            // It serves the task.
            me.tick(FIRST, |_, _| {});
        }),
        Box::new(move |me| {
            me.tick(SECOND, |host, world| {
                fire(host, world, ONE, [4, 0, 0]);
                inside.wait();
                assert!(fire(host, world, ONE, [0, 1, 0]), "its handler ran");
            });
        }),
    ]);
    assert!(decided.load(Ordering::SeqCst), "the event was let through");
    assert!(!refused(), "both handlers ran");
}

/// The End's exit portal (`soulshale.events` 1.77) is told to a plugin built for it, which can
/// keep it away, and not to an older one, which would take it for a nether portal.
#[test]
fn only_a_plugin_built_for_the_exit_portal_hears_of_it() {
    let _one = HOSTS.lock().unwrap_or_else(PoisonError::into_inner);
    let heard = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&heard);
    let hooks: Hooks = Box::new(move |_| {
        let hook: Hook = Box::new(move |_| {
            count.fetch_add(1, Ordering::SeqCst);
        });
        HashMap::from([(1, hook)])
    });
    let running = start("portal", 1, hooks);
    running.run(vec![Box::new(move |me| {
        me.tick(FIRST, |host, world| {
            for (kind, hear) in [(portal_kind::END, 1), (portal_kind::NETHER, 2)] {
                let cancelled = fire_with(host, world, event::PORTAL_CREATE, kind, [1, 1, 0]);
                assert!(cancelled, "a portal of kind {kind}");
                assert_eq!(heard.swap(0, Ordering::SeqCst), hear, "of kind {kind}");
            }
        });
    })]);
}

/// A plugin's own grants are left out of a list of permissions on request, those of another plugin
/// in the layer are not.
#[test]
fn a_plugin_asks_for_permissions_without_its_own_grants() {
    let _one = HOSTS.lock().unwrap_or_else(PoisonError::into_inner);
    let running = start("permissions", 1, Box::new(|_| HashMap::new()));
    running.run(vec![Box::new(|me| {
        me.tick(FIRST, |host, world| {
            // For itself its only grant is its own.
            assert!(!fire(host, world, TWO, [5, 0, 0]));
            assert!(fire(host, world, ONE, [5, 0, 0]), "the lists are right");
        });
    })]);
}

/// Which other plugins keep a world loaded is told only to a plugin that may read the list of
/// plugins; its own id every plugin gets.
#[test]
fn the_plugins_that_hold_chunks_are_named_with_the_right_to_list_them() {
    let _one = HOSTS.lock().unwrap_or_else(PoisonError::into_inner);
    let running = start("chunk-holds", 1, Box::new(|_| HashMap::new()));
    running.run(vec![Box::new(|me| {
        me.tick(FIRST, |host, world| {
            assert!(fire(host, world, ONE, [6, 3, 0]), "all have a name");
            // `portal` finds itself, `old-portal` nobody: each cancels one of the events.
            let portals = |world: &mut dyn World, named| {
                let kind = event::PORTAL_CREATE;
                fire_with(host, world, kind, portal_kind::NETHER, [6, named, 0])
            };
            assert!(portals(world, 1), "`portal` gets its own id");
            assert!(portals(world, 0), "`old-portal` gets no id");
            assert!(!portals(world, 3), "neither gets the others");
        });
    })]);
}

/// How the server stops a plugin.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Stop,
    Reload,
    TurnOff,
}

/// Types `/wasm reload one`.
fn reload_one(host: &PluginHost) {
    let trees = host.command_trees();
    let wasm = trees.iter().find(|t| t.root.name == "wasm").unwrap();
    let reload = wasm.root.children.iter().find(|n| n.name == "reload");
    let command = reload.unwrap().children[0].executes.unwrap();
    let args = [Arg {
        name: "plugin".to_owned(),
        value: ArgValue::Text("one".to_owned()),
    }];
    host.execute_command(command, &Sender::default(), "wasm reload one", &args, None);
}

/// A plugin writes a block and saves its world while it is disabled, as a native one with every
/// world does. A task of it, or of another plugin, which hears of the save, waits for a block of that world
/// meanwhile: both end.
#[test]
fn a_plugin_saves_a_world_while_it_is_disabled() {
    let _one = HOSTS.lock().unwrap_or_else(PoisonError::into_inner);
    let logs = |line: &str| {
        let log = LOG.0.lock().unwrap();
        log.iter().filter(|l| l.contains(line)).count()
    };
    for end in [End::Stop, End::Reload, End::TurnOff] {
        for task in [None, Some(ONE), Some(TWO)] {
            // The server stops `two` first: `one` hears of its save.
            let (saver, hears) = if end == End::Stop {
                (TWO, "[one] hears a save")
            } else {
                (ONE, "[two] hears a save")
            };
            let case = format!("{end:?} with a task of {task:?}");
            let written = Arc::new(Mutex::new(Vec::new()));
            let writes = Arc::clone(&written);
            let hooks: Hooks = Box::new(move |_| {
                let hook = |x: i32| -> (i32, Hook) {
                    let writes = Arc::clone(&writes);
                    (x, Box::new(move |_| writes.lock().unwrap().push(x)))
                };
                HashMap::from([hook(7), hook(9)])
            });
            let running = start(&format!("save-{end:?}-{task:?}"), 1, hooks);
            let (tell, told) = channel();
            let me = running.clone();
            std::thread::spawn(move || {
                let (host, server) = (&*me.host, &*me.server);
                let owned = server.slots.each_ref().map(|(_, slot)| slot.own());
                fire(host, &mut Step(FIRST, server), saver, [7, 0, 0]);
                if let Some(plugin) = task {
                    fire(host, &mut Step(FIRST, server), plugin, [4, 0, 0]);
                }
                let mut lent = Lent {
                    host,
                    server,
                    saves: Vec::new(),
                };
                let mut tick = 0;
                // The task waits for the world by then: nobody lends it here.
                while task.is_some() && !server.slot(FIRST).pending() {
                    host.run_global_tasks(tick, &mut lent);
                    tick += 1;
                    std::thread::sleep(Duration::from_millis(1));
                }
                match end {
                    End::Stop => host.disable_all(&mut lent),
                    End::Reload => reload_one(host),
                    End::TurnOff => {
                        let one = host.find_targets("one").remove(0);
                        host.switch_child(&one, false, &Sender::default(), None)
                            .expect("it is turned off");
                    }
                }
                // A tick, with its safe point, while the layer waits for the task.
                while lent.saves.is_empty() && end != End::Stop {
                    host.run_global_tasks(tick, &mut lent);
                    tick += 1;
                    server.slot(FIRST).serve(&mut Step(FIRST, server), true);
                    std::thread::yield_now();
                }
                let saves = std::mem::take(&mut lent.saves);
                host.disable_all(&mut lent);
                drop(owned);
                let _ = tell.send(saves);
            });
            let saves = told.recv_timeout(HANGS);
            assert_eq!(saves, Ok(vec![(FIRST, true)]), "{case}");
            assert_eq!(logs("at the end: Ok(true) Ok(())"), 1, "{case}");
            assert_eq!(logs(hears), 1, "{case}");
            let mut written = written.lock().unwrap().clone();
            written.sort_unstable();
            let all: &[i32] = if task.is_some() { &[7, 9] } else { &[7] };
            assert_eq!(written, all, "{case}");
        }
    }
}
