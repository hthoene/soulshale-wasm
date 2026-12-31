//! What waits for a guest while its background task runs: events that only tell something come
//! later, each once and in order, whatever ends the wait. The others make the server wait still.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

mod common;

use std::path::Path;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use common::lookups::end_lookup;
use common::switches::{DISABLE, ask};
use common::trims::{end_check, end_job, end_places};
use common::{background, chat_to, child, fire_to, global, host, install, logged, results, world};
use soulshale_abi::data::PackProblem;
use soulshale_abi::events::{
    LevelChangeEvent, PermissionsEvent, PlayerJoinEvent, ReloadFinishEvent, event,
};
use soulshale_abi::{Ctx, EventHeader, Items, Str, TextOut, Uuid, WorldHandle, status};

/// Longer than the server waits for a guest at first (250 ms).
const SOON: Duration = Duration::from_millis(1000);
/// `/wasm reload`.
const RELOAD: u32 = 4;
/// The most entries that wait.
const MOST: i32 = 4096;

fn header<E>(kind: u32) -> EventHeader {
    EventHeader {
        size: soulshale_abi::size_of::<E>(),
        kind,
        cancelled: 0,
    }
}

fn level(id: &str, ctx: Ctx, new_level: i32) {
    let mut e = LevelChangeEvent {
        header: header::<LevelChangeEvent>(event::PLAYER_LEVEL_CHANGE),
        player: Uuid::from_u128(7),
        old_level: 0,
        new_level,
    };
    fire_to(child(id).unwrap().id, ctx, &mut e);
}

/// A join whose strings and record are gone when this returns.
fn join(id: &str, ctx: Ctx, name: &str) {
    comes_or_goes(event::PLAYER_JOIN, id, ctx, name);
}

fn comes_or_goes(kind: u32, id: &str, ctx: Ctx, name: &str) {
    unsafe extern "C" fn set(_: *mut core::ffi::c_void, _: Str, _: u32) {}
    let out = TextOut {
        size: soulshale_abi::size_of::<TextOut>(),
        state: core::ptr::null_mut(),
        set,
    };
    let mut name = name.to_owned();
    let mut e = PlayerJoinEvent {
        header: header::<PlayerJoinEvent>(kind),
        player: Uuid::from_u128(7),
        name: Str::new(&name),
        world: WorldHandle {
            index: 0,
            generation: 1,
        },
        message: Str::new(""),
        message_out: &raw const out,
        reason: 0,
    };
    fire_to(child(id).unwrap().id, ctx, &mut e);
    // SAFETY: still text.
    unsafe { name.as_bytes_mut() }.fill(b'?');
}

/// A change of several permission nodes: a list of strings.
fn nodes(id: &str, ctx: Ctx, nodes: &[&str]) {
    let mut text = nodes.concat();
    let mut rest = text.as_str();
    let mut list = Vec::new();
    for node in nodes {
        let (one, more) = rest.split_at(node.len());
        list.push(Str::new(one));
        rest = more;
    }
    let mut e = PermissionsEvent {
        header: header::<PermissionsEvent>(event::PERMISSIONS_CHANGED),
        player: Uuid::from_u128(7),
        node: Str::new(""),
        change: 0,
        nodes: Items::new(&list),
    };
    fire_to(child(id).unwrap().id, ctx, &mut e);
    list.fill(Str::EMPTY);
    // SAFETY: still text.
    unsafe { text.as_bytes_mut() }.fill(b'?');
}

/// The end of a reload with problems at `ids`, whose records are longer than this layer's.
fn reload(id: &str, number: u64, ids: &[&str]) {
    #[repr(C)]
    struct Newer {
        problem: PackProblem,
        later: u64,
    }
    let list: Vec<Newer> = ids
        .iter()
        .map(|id| Newer {
            problem: PackProblem {
                size: soulshale_abi::size_of::<Newer>(),
                effect: 1,
                pack: Str::new("file/pack"),
                file: Str::EMPTY,
                registry: Str::EMPTY,
                id: Str::new(id),
                message: Str::new("why"),
            },
            later: u64::MAX,
        })
        .collect();
    let mut e = ReloadFinishEvent {
        header: header::<ReloadFinishEvent>(event::RESOURCES_RELOAD_FINISH),
        cause: 1,
        failed: 0,
        number,
        problems: Items {
            ptr: list.as_ptr().cast(),
            len: list.len(),
        },
    };
    fire_to(child(id).unwrap().id, global(), &mut e);
    assert!(list.iter().all(|l| l.later == u64::MAX));
}

fn count(dir: &Path, id: &str, line: &str) -> usize {
    results(dir, id).iter().filter(|l| *l == line).count()
}

/// A guest whose background task runs until [`Busy::end`].
struct Busy<'a> {
    dir: &'a Path,
    id: &'static str,
    task: JoinHandle<()>,
    /// The lines the guest had written when the task began.
    before: usize,
}

fn busy<'a>(dir: &'a Path, id: &'static str) -> Busy<'a> {
    let _ = std::fs::remove_file(dir.join(id).join("go"));
    let waits = count(dir, id, "waits");
    let task = common::run_background(child(id).unwrap().id);
    while count(dir, id, "waits") == waits {
        assert!(!task.is_finished(), "the task ended early");
        std::thread::sleep(Duration::from_millis(1));
    }
    Busy {
        dir,
        id,
        task,
        before: results(dir, id).len(),
    }
}

impl Busy<'_> {
    /// What the guest wrote since the task began.
    fn heard(&self) -> Vec<String> {
        results(self.dir, self.id).split_off(self.before)
    }

    fn end(self) -> impl Fn() -> Vec<String> {
        std::fs::write(self.dir.join(self.id).join("go"), "").unwrap();
        self.task.join().unwrap();
        let (dir, id, before) = (self.dir.to_owned(), self.id, self.before);
        move || results(&dir, id).split_off(before)
    }
}

/// The layer's own task in the next ticks.
fn tick() {
    common::skip_delays();
    common::run_tasks(global());
}

#[test]
fn what_only_tells_something_comes_later() {
    let wasm = common::build_guests(&["soulshale-wasm-test-hostile"]).remove(0);
    let dir = common::folder("backlog");
    host().checks = Some(Vec::new());
    std::fs::create_dir_all(dir.join("checks")).unwrap();
    std::fs::write(dir.join("checks/mode"), "backlog").unwrap();
    std::fs::write(dir.join("checks/check"), "").unwrap();
    install(&dir, &wasm, "checks", &["data.packs"], |_| {});
    std::fs::create_dir_all(dir.join("lookups")).unwrap();
    std::fs::write(dir.join("lookups/mode"), "backlog").unwrap();
    std::fs::write(dir.join("lookups/look-up"), "").unwrap();
    install(&dir, &wasm, "lookups", &[], |_| {});
    let trimmers = ["ends", "ends-many", "ends-again", "ends-crash"];
    let grants = trimmers.map(|id| format!("{id} = [\"trim.delete\"]\n"));
    std::fs::write(
        dir.join("permissions.toml"),
        format!("[grants]\nchecks = [\"data.packs\"]\n{}", grants.concat()),
    )
    .unwrap();
    for id in trimmers {
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(id).join("mode"), "backlog").unwrap();
        install(&dir, &wasm, id, &["trim.delete"], |_| {});
    }
    for id in [
        "order", "alone", "waits", "asked", "full", "off", "again", "gone", "crash", "stop",
    ] {
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(id).join("mode"), "backlog").unwrap();
        install(&dir, &wasm, id, &[], |m| {
            if !["waits", "asked"].contains(&id) {
                m.late_events = vec!["PLAYER_JOIN".to_owned()];
            }
        });
    }
    std::fs::create_dir_all(dir.join("arrivals")).unwrap();
    std::fs::write(dir.join("arrivals/mode"), "arrivals").unwrap();
    install(&dir, &wasm, "arrivals", &[], |_| {});
    install(&dir, &wasm, "apart", &[], |m| {
        m.threading = soulshale_wasm_manifest::Threading::PerOwner;
    });
    for (id, name) in [
        ("no-drops", "ENTITY_DROPS"),
        ("no-death", "PLAYER_DEATH"),
        ("no-tick", "TICK_END"),
        ("no-typo", "PLAYER_JOINS"),
    ] {
        install(&dir, &wasm, id, &[], |m| {
            m.late_events = vec![name.to_owned()];
        });
    }
    common::start();
    for (id, why) in [
        ("no-drops", "names ENTITY_DROPS, which cannot come later"),
        ("no-death", "names PLAYER_DEATH, which cannot come later"),
        ("no-tick", "names TICK_END, which cannot come later"),
        ("no-typo", "names the unknown event PLAYER_JOINS"),
    ] {
        assert!(child(id).is_none() && logged(why), "{id}");
    }

    in_order_before_newer_calls(&dir);
    by_the_layer_itself(&dir);
    a_join_waits_unless_the_author_allows_it(&dir);
    the_server_asks_before_a_player_joins(&dir);
    a_full_list_makes_the_server_wait(&dir);
    before_the_guest_is_turned_off_or_reloaded(&dir);
    not_to_a_removed_handler(&dir);
    not_after_a_crash(&dir);
    the_ends_of_jobs_and_reloads_come_later(&dir);
    no_job_begins_while_too_many_ends_wait(&dir);
    only_the_plugin_that_began_a_job_hears_its_end(&dir);
    a_player_leaves_while_a_check_of_data_packs_runs(&dir);
    a_player_leaves_while_a_profile_lookup_hangs(&dir);

    // The server's stop.
    let task = busy(&dir, "stop");
    level("stop", world(0), 1);
    join("stop", world(1), "Alex");
    let heard = task.end();
    common::stop();
    assert_eq!(heard(), ["woke", "level 1", "join Alex", "disable backlog"]);
}

fn in_order_before_newer_calls(dir: &Path) {
    let task = busy(dir, "order");
    let start = Instant::now();
    level("order", world(0), 1);
    level("order", world(1), 2);
    nodes("order", global(), &["a.use", "b.see"]);
    join("order", world(0), "Alex");
    // Two runs that are due are one later.
    let id = child("order").unwrap().id;
    for _ in 0..2 {
        let tasks = host().tasks.clone();
        let seldom = tasks
            .iter()
            .find(|t| t.plugin == id && t.spec.period_ticks == 40)
            .unwrap();
        // SAFETY: the task's own function and data.
        let _ = unsafe { (seldom.spec.run)(seldom.spec.user, global()) };
    }
    level("order", world(1), 3);
    assert!(start.elapsed() < SOON, "{:?}", start.elapsed());
    assert!(task.heard().is_empty(), "{:?}", task.heard());
    assert!(logged("order: a background task keeps it busy, so it gets"));
    let heard = task.end();
    // A call on a thread of its own does not deliver; one of another world does.
    chat_to(Some(id), background(), "login");
    chat_to(Some(id), world(2), "newer");
    let all = [
        "woke",
        "chat login",
        "level 1",
        "level 2",
        "nodes a.use b.see",
        "join Alex",
        "seldom",
        "level 3",
        "chat newer",
    ];
    assert_eq!(heard(), all);
    assert!(logged(
        "order: it set the message of an event that came late"
    ));
    // Nothing comes twice.
    let entered = heard().len();
    chat_to(Some(id), world(0), "last");
    assert_eq!(heard()[entered..], ["chat last"]);
}

fn by_the_layer_itself(dir: &Path) {
    let task = busy(dir, "alone");
    level("alone", world(0), 1);
    level("alone", world(0), 2);
    let start = Instant::now();
    for _ in 0..20 {
        common::skip_delays();
        let layer = host()
            .tasks
            .iter()
            .filter(|t| t.spec.delay_ticks == 0)
            .count();
        assert!(layer > 0);
        deliver_tasks();
    }
    assert!(start.elapsed() < SOON, "{:?}", start.elapsed());
    assert!(task.heard().is_empty());
    let heard = task.end();
    common::skip_delays();
    deliver_tasks();
    assert_eq!(heard(), ["woke", "level 1", "level 2"]);
}

/// Runs the layer's own tasks, none of a guest.
fn deliver_tasks() {
    let guests: Vec<_> = host().children.iter().map(|c| c.id).collect();
    let (of_guests, own): (Vec<_>, Vec<_>) = std::mem::take(&mut host().tasks)
        .into_iter()
        .partition(|t| guests.contains(&t.plugin));
    host().tasks = own;
    common::run_tasks(global());
    host().tasks.extend(of_guests);
}

fn a_join_waits_unless_the_author_allows_it(dir: &Path) {
    let task = busy(dir, "waits");
    let joins = std::thread::spawn(|| join("waits", world(0), "Alex"));
    std::thread::sleep(SOON);
    assert!(!joins.is_finished(), "the server waits");
    level("waits", world(1), 1);
    let heard = task.end();
    joins.join().unwrap();
    // It waited itself and still comes after what waits in the list.
    let mut lines = heard();
    assert_eq!(lines.pop().as_deref(), Some("join Alex"));
    assert_eq!(lines, ["woke", "level 1"]);
}

fn the_server_asks_before_a_player_joins(dir: &Path) {
    // Its joins come later, or beside its tasks.
    for id in ["order", "apart"] {
        assert!(common::lets_join(child(id).unwrap().id).is_none(), "{id}");
    }
    // It hears only that a player arrives in a world, which comes before the join.
    let id = child("arrivals").unwrap().id;
    let task = busy(dir, "arrivals");
    assert_eq!(common::lets_join(id), Some(false));
    let _ = task.end();
    assert_eq!(common::lets_join(id), Some(true));
    let id = child("asked").unwrap().id;
    let task = busy(dir, "asked");
    let start = Instant::now();
    assert_eq!(common::lets_join(id), Some(false));
    assert!(start.elapsed() < SOON, "it answers at once");
    let heard = task.end();
    // From the answer on, no task gets in before the player.
    std::fs::remove_file(dir.join("asked/go")).unwrap();
    assert_eq!(common::lets_join(id), Some(true));
    let next = common::run_background(id);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(common::lets_join(id), Some(true));
    join("asked", world(0), "Alex");
    assert_eq!(heard(), ["woke", "join Alex"]);
    // Then it runs.
    while heard().len() < 3 {
        assert!(!next.is_finished(), "the task ended early");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(common::lets_join(id), Some(false));
    std::fs::write(dir.join("asked/go"), "").unwrap();
    next.join().unwrap();
    assert_eq!(heard(), ["woke", "join Alex", "waits", "woke"]);
}

fn a_full_list_makes_the_server_wait(dir: &Path) {
    let task = busy(dir, "full");
    for i in 0..MOST {
        level("full", world(0), 100 + i);
    }
    assert!(!logged("full: too much waits for it"));
    let last = std::thread::spawn(|| level("full", world(0), 99));
    std::thread::sleep(Duration::from_millis(200));
    assert!(!last.is_finished(), "the server waits");
    let heard = task.end();
    last.join().unwrap();
    assert!(logged("full: too much waits for it"));
    let mut all = vec!["woke".to_owned()];
    all.extend((0..MOST).map(|i| format!("level {}", 100 + i)));
    all.push("level 99".to_owned());
    assert!(heard() == all, "{} lines", heard().len());
}

fn before_the_guest_is_turned_off_or_reloaded(dir: &Path) {
    for id in ["off", "again"] {
        let old = child(id).unwrap().id;
        let task = busy(dir, id);
        level(id, world(0), 1);
        if id == "off" {
            ask(DISABLE, id);
        } else {
            assert_eq!(common::wasm_command(RELOAD, &[("plugin", id)]), 1);
        }
        common::run_tasks(global());
        // Also what comes while it waits for the task to end.
        join(id, world(1), "Alex");
        let heard = task.end();
        common::run_until(|| {
            common::skip_delays();
            host().children.iter().any(|c| c.id == old && c.removed)
        });
        let lines = heard();
        let end = lines.iter().position(|l| l == "disable backlog").unwrap();
        let events = |l: &&String| *l != "seldom";
        let before: Vec<_> = lines[..end].iter().filter(events).collect();
        assert_eq!(before, ["woke", "level 1", "join Alex"], "{id}");
        // The new instance hears nothing of it.
        tick();
        let after = heard().split_off(end);
        let again = |l: &String| l.starts_with("level") || l.starts_with("join");
        assert!(!after.iter().any(again), "{id}: {after:?}");
    }
}

fn not_to_a_removed_handler(dir: &Path) {
    let id = child("gone").unwrap().id;
    let task = busy(dir, "gone");
    level("gone", world(0), 1);
    join("gone", world(0), "Alex");
    level("gone", world(0), 2);
    common::remove_handlers(id, event::PLAYER_LEVEL_CHANGE);
    let heard = task.end();
    chat_to(Some(id), world(0), "newer");
    assert_eq!(heard(), ["woke", "join Alex", "chat newer"]);
}

fn not_after_a_crash(dir: &Path) {
    let id = child("crash").unwrap().id;
    let task = busy(dir, "crash");
    for new_level in [12, 13, 14, 15] {
        level("crash", world(0), new_level);
    }
    let heard = task.end();
    chat_to(Some(id), world(0), "newer");
    common::run_until(|| host().children.iter().any(|c| c.id == id && c.removed));
    assert_eq!(heard(), ["woke", "level 12", "level 13"]);
    assert!(logged(
        "crash: 2 events and task runs that waited for it are gone with it"
    ));
}

/// Lets the guest begin trim jobs up to the number `last`.
fn begin_jobs(dir: &Path, id: &str, last: i32) {
    for n in 1..=last {
        level(id, world(0), -n);
        assert_eq!(count(dir, id, &format!("begin {n} 0")), 1);
    }
}

fn the_ends_of_jobs_and_reloads_come_later(dir: &Path) {
    begin_jobs(dir, "ends", 3);
    let task = busy(dir, "ends");
    let start = Instant::now();
    level("ends", world(0), 1);
    assert_eq!(end_job(global(), "one"), status::OK);
    reload("ends", 9, &["a:b", "c:d"]);
    assert_eq!(end_job(global(), "two"), status::OK);
    level("ends", world(0), 2);
    assert!(start.elapsed() < SOON, "{:?}", start.elapsed());
    assert!(task.heard().is_empty(), "{:?}", task.heard());
    let heard = task.end();
    common::skip_delays();
    deliver_tasks();
    let all = [
        "woke",
        "level 1",
        "end 1 one [0, 6]",
        "reload 9 a:b c:d",
        "end 2 two [0, 6]",
        "level 2",
    ];
    let of = |lines: Vec<String>| -> Vec<String> {
        lines.into_iter().filter(|l| l != "freed").collect()
    };
    assert_eq!(of(heard()), all);
    assert_eq!(count(dir, "ends", "freed"), 2, "each data once");
    // One that finds the guest free comes at once.
    assert_eq!(end_job(global(), "three"), status::OK);
    assert_eq!(of(heard())[all.len()..], ["end 3 three [0, 6]"]);
    tick();
    assert_eq!(count(dir, "ends", "freed"), 3);
    // The places of a world, too.
    level("ends", world(0), -200);
    assert_eq!(count(dir, "ends", "begin places 0"), 1);
    assert_eq!(common::host().places[0].rect, [-9, 2, 36, 45]);
    let task = busy(dir, "ends");
    assert_eq!(end_places(global(), &[(40, 41), (-7, 2)]), status::OK);
    assert!(task.heard().is_empty(), "{:?}", task.heard());
    let heard = task.end();
    common::skip_delays();
    deliver_tasks();
    let places = "places [(40, 41, 4, 4), (-7, 2, 4, 4)] unread 2";
    assert_eq!(of(heard()), ["woke", places]);
    assert_eq!(count(dir, "ends", "freed"), 4);
}

fn no_job_begins_while_too_many_ends_wait(dir: &Path) {
    begin_jobs(dir, "ends-many", 16);
    std::fs::write(dir.join("ends-many/more"), "").unwrap();
    let task = busy(dir, "ends-many");
    for _ in 0..16 {
        assert_eq!(end_job(global(), "many"), status::OK);
    }
    let heard = task.end();
    chat_to(Some(child("ends-many").unwrap().id), world(0), "newer");
    let mut lines = heard();
    assert!(lines.contains(&format!("begin 99 {}", status::LIMIT)));
    lines.retain(|l| l.starts_with("end "));
    let all: Vec<_> = (1..=16).map(|n| format!("end {n} many [0, 6]")).collect();
    assert_eq!(lines, all);
}

fn only_the_plugin_that_began_a_job_hears_its_end(dir: &Path) {
    let id = "ends-again";
    let old = child(id).unwrap().id;
    begin_jobs(dir, id, 2);
    let task = busy(dir, id);
    assert_eq!(end_job(global(), "one"), status::OK);
    assert_eq!(common::wasm_command(RELOAD, &[("plugin", id)]), 1);
    common::run_tasks(global());
    let heard = task.end();
    common::run_until(|| {
        common::skip_delays();
        host().children.iter().any(|c| c.id == old && c.removed)
    });
    assert_ne!(end_job(global(), "two"), status::OK, "it is gone");
    tick();
    let lines = heard();
    let told = |l: &String| l.starts_with("end ");
    let end = lines.iter().position(|l| l == "disable backlog").unwrap();
    assert_eq!(lines.iter().position(told), Some(1), "{lines:?}");
    assert_eq!(lines.iter().filter(|l| told(l)).count(), 1);
    assert!(end > 1);

    let id = "ends-crash";
    let old = child(id).unwrap().id;
    begin_jobs(dir, id, 1);
    let task = busy(dir, id);
    level(id, world(0), 13);
    assert_eq!(end_job(global(), "one"), status::OK);
    let heard = task.end();
    chat_to(Some(old), world(0), "newer");
    common::run_until(|| host().children.iter().any(|c| c.id == old && c.removed));
    assert_eq!(heard(), ["woke", "level 13"]);
}

fn a_player_leaves_while_a_check_of_data_packs_runs(dir: &Path) {
    // Its background task begins the check and returns.
    let task = busy(dir, "checks");
    let heard = task.end();
    let begun = [
        "woke".to_owned(),
        format!("waiting check {}", status::UNSUPPORTED),
        "check 0".to_owned(),
    ];
    assert_eq!(heard(), begun);
    let start = Instant::now();
    comes_or_goes(event::PLAYER_LEAVE, "checks", world(0), "Alex");
    assert!(start.elapsed() < SOON, "{:?}", start.elapsed());
    assert_eq!(heard()[begun.len()..], ["leave"]);

    // The end comes later when another task runs then.
    std::fs::remove_file(dir.join("checks/check")).unwrap();
    let task = busy(dir, "checks");
    let start = Instant::now();
    assert_eq!(end_check(global(), &["a:b", "c:d"]), status::OK);
    assert!(start.elapsed() < SOON, "{:?}", start.elapsed());
    assert!(task.heard().is_empty());
    let heard = task.end();
    common::skip_delays();
    deliver_tasks();
    tick();
    let lines: Vec<_> = heard().into_iter().filter(|l| l != "seldom").collect();
    assert_eq!(lines, ["woke", "found a:b c:d", "freed"]);
}

fn a_player_leaves_while_a_profile_lookup_hangs(dir: &Path) {
    // It needs no right. The background task begins the lookup and returns.
    let heard = busy(dir, "lookups").end();
    assert_eq!(heard(), ["woke", "look up 0"]);
    let start = Instant::now();
    comes_or_goes(event::PLAYER_LEAVE, "lookups", world(0), "Alex");
    assert!(start.elapsed() < SOON, "{:?}", start.elapsed());
    assert_eq!(heard()[2..], ["leave"]);

    // The profile comes later when another task runs then.
    std::fs::remove_file(dir.join("lookups/look-up")).unwrap();
    let task = busy(dir, "lookups");
    let start = Instant::now();
    assert_eq!(end_lookup(global(), "{\"name\":\"Alex\"}"), status::OK);
    assert!(start.elapsed() < SOON, "{:?}", start.elapsed());
    assert!(task.heard().is_empty());
    let heard = task.end();
    common::skip_delays();
    deliver_tasks();
    tick();
    let lines: Vec<_> = heard().into_iter().filter(|l| l != "seldom").collect();
    assert_eq!(lines, ["woke", "profile {\"name\":\"Alex\"}", "freed"]);

    // One that ended waits when the plugin crashes: its next instance hears nothing of it.
    std::fs::write(dir.join("lookups/look-up"), "").unwrap();
    let _ = busy(dir, "lookups").end();
    let old = child("lookups").unwrap().id;
    let task = busy(dir, "lookups");
    level("lookups", world(0), 13);
    assert_eq!(end_lookup(global(), "{}"), status::OK);
    let heard = task.end();
    chat_to(Some(old), world(0), "newer");
    common::run_until(|| host().children.iter().any(|c| c.id == old && c.removed));
    let lines = heard();
    assert!(lines.contains(&"level 13".to_owned()), "{lines:?}");
    assert!(!lines.iter().any(|l| l.starts_with("profile")), "{lines:?}");
}
