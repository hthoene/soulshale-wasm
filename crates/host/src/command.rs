//! `/wasm`: list, info, reload, enable, disable, grant and approve, with coloured texts, hover, click
//! and tab completion.

use core::ffi::c_void;
use std::sync::{Arc, PoisonError};

use soulshale_abi::commands::{
    CommandInvocation, CommandNode, CommandSpec, Sender, SuggestRequest, arg, node, node_index,
    sender,
};
use soulshale_abi::{Ctx, Items, ListSink, Status, Str, Text, Uuid, status};

use soulshale_wasm_manifest::{READ, called};

use crate::guest::{Guest, Status as GuestStatus};
use crate::rt::Fail;
use crate::{Action, Layer, native};

/// Who gets a command's answers.
#[derive(Clone, Copy, Debug)]
pub enum Reply {
    /// The console (the log).
    Console,
    /// A player.
    Player(Uuid),
}

impl Reply {
    /// The answers for a sender.
    ///
    /// # Safety
    /// `sender` is null or valid during the call.
    pub unsafe fn of(sender: *const Sender) -> Reply {
        // The record grows at its end: an older server's has the kind and the player too.
        const NEEDED: usize = core::mem::offset_of!(Sender, entity) + size_of::<Uuid>();
        if sender.is_null() {
            return Reply::Console;
        }
        // SAFETY: the caller's promise; the record opens with its size, and what is read lies in it.
        unsafe {
            if (&raw const (*sender).size).read() as usize >= NEEDED
                && (&raw const (*sender).kind).read() == sender::PLAYER
            {
                Reply::Player((&raw const (*sender).entity).read())
            } else {
                Reply::Console
            }
        }
    }

    /// Sends a text.
    pub fn send(&self, msg: &text::Msg) {
        let Some(layer) = crate::layer() else {
            return;
        };
        match self {
            Reply::Console => native::info(&msg.plain()),
            Reply::Player(uuid) => {
                if let Some(players) = layer.tables.players {
                    let json = msg.said();
                    // SAFETY: the host's table; the text lives during the call.
                    let _ = unsafe { (players.send_message)(layer.id, *uuid, Text::json(&json)) };
                }
            }
        }
    }
}

/// The status of a guest's command that ended with `r`. When the guest could not run it, its
/// sender learns why: the server only says that the command failed. It says itself that a guest
/// is busy (`BUSY`).
pub fn ran(user: *mut c_void, invocation: *const CommandInvocation, r: Result<(), Fail>) -> Status {
    if let Err(fail) = &r
        && fail.skipped
        // SAFETY: the host passes back the user data of the registration.
        && let Some(cb) = unsafe { crate::shared::find(user) }
        // SAFETY: the host's record, valid for the call.
        && let Some(invocation) = unsafe { invocation.as_ref() }
    {
        // SAFETY: the sender of the record.
        let reply = unsafe { Reply::of(invocation.sender) };
        reply.send(&text::not_run(&cb.guest.id, &fail.message));
    }
    crate::rt::answered(status::ERROR, r)
}

/// The commands' numbers.
mod cmd {
    pub const LIST: u32 = 1;
    pub const INFO: u32 = 2;
    pub const RELOAD_ALL: u32 = 3;
    pub const RELOAD: u32 = 4;
    pub const ENABLE: u32 = 5;
    pub const DISABLE: u32 = 6;
    pub const GRANT: u32 = 7;
    pub const APPROVE: u32 = 8;
}

/// The suggestion providers' numbers.
mod sug {
    pub const ENABLED: u32 = 1;
    pub const FILES: u32 = 2;
    pub const CAPABILITIES: u32 = 3;
    pub const WAITING: u32 = 4;
    pub const DISABLED: u32 = 5;
}

fn literal(parent: u32, name: &'static str, executes: u32) -> CommandNode {
    CommandNode {
        parent,
        kind: node::LITERAL,
        name: Str::new(name),
        arg_type: 0,
        has_min: 0,
        min: 0.0,
        has_max: 0,
        max: 0.0,
        level: 3,
        permission: Str::new(""),
        executes,
        suggests: 0,
    }
}

fn argument(parent: u32, name: &'static str, suggests: u32, executes: u32) -> CommandNode {
    CommandNode {
        kind: node::ARGUMENT,
        arg_type: arg::WORD,
        suggests,
        ..literal(parent, name, executes)
    }
}

/// Adds `/wasm`.
pub fn register(layer: &Layer) {
    let Some(commands) = layer.tables.commands else {
        return;
    };
    let nodes = [
        literal(node_index::ROOT, "wasm", cmd::LIST),
        literal(0, "list", cmd::LIST),
        literal(0, "info", 0),
        argument(2, "plugin", sug::FILES, cmd::INFO),
        literal(0, "reload", cmd::RELOAD_ALL),
        argument(4, "plugin", sug::FILES, cmd::RELOAD),
        literal(0, "enable", 0),
        argument(6, "plugin", sug::DISABLED, cmd::ENABLE),
        literal(0, "disable", 0),
        argument(8, "plugin", sug::ENABLED, cmd::DISABLE),
        literal(0, "grant", 0),
        argument(10, "plugin", sug::FILES, 0),
        argument(11, "capability", sug::CAPABILITIES, cmd::GRANT),
        literal(0, "approve", 0),
        argument(13, "plugin", sug::WAITING, cmd::APPROVE),
    ];
    let spec = CommandSpec {
        size: soulshale_abi::size_of::<CommandSpec>(),
        nodes: Items::new(&nodes),
        execute,
        suggest: Some(suggest),
        user: core::ptr::null_mut(),
        flags: 0,
        registries: Items::new(&[]),
    };
    // SAFETY: the host's table; the record lives during the call (the host copies it).
    let s = unsafe { (commands.add)(layer.id, &raw const spec) };
    if s != status::OK {
        native::warn(&format!("could not add /wasm (status {s})"));
    }
}

/// An argument of an invocation by name.
fn arg_text(args: Items<soulshale_abi::commands::CommandArg>, name: &str) -> String {
    // SAFETY: the host's arguments, valid during the call.
    unsafe { crate::rt::records(args.ptr, args.len) }
        // SAFETY: as above.
        .find(|a| unsafe { crate::rt::string(a.name) } == name)
        // SAFETY: as above.
        .map(|a| unsafe { crate::rt::string(a.text) })
        .unwrap_or_default()
}

unsafe extern "C" fn execute(
    _user: *mut c_void,
    _ctx: Ctx,
    invocation: *const CommandInvocation,
    result: *mut i32,
) -> Status {
    // SAFETY: the host's invocation, valid during the call.
    let (Some(inv), Some(layer)) = (unsafe { invocation.as_ref() }, crate::layer()) else {
        return status::INVALID_ARGUMENT;
    };
    // SAFETY: the host's sender, valid during the call.
    let reply = unsafe { Reply::of(inv.sender) };
    let id = arg_text(inv.args, "plugin");
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run(
            layer,
            inv.command,
            &id,
            &arg_text(inv.args, "capability"),
            reply,
        )
    }));
    let ok = match r {
        Ok(ok) => ok,
        Err(_) => {
            reply.send(&text::error("The command failed, the log says why."));
            false
        }
    };
    // SAFETY: the host's result place, valid during the call.
    if let Some(out) = unsafe { result.as_mut() } {
        *out = i32::from(ok);
    }
    status::OK
}

fn run(layer: &Layer, command: u32, id: &str, capability: &str, reply: Reply) -> bool {
    match command {
        cmd::LIST => reply.send(&text::list(layer)),
        cmd::INFO => reply.send(&text::info(layer, id)),
        cmd::RELOAD_ALL => {
            reply.send(&text::note("Reloading every WebAssembly plugin."));
            layer.defer(Action::Reload(None, reply));
        }
        cmd::RELOAD => {
            if layer.guest(id).is_none() && layer.find(id).is_none() {
                reply.send(&text::unknown(id));
                return false;
            }
            reply.send(&text::note("Reloading ").value(id).text("."));
            layer.defer(Action::Reload(Some(id.to_owned()), reply));
        }
        cmd::ENABLE if layer.switches.is_off(id) => {
            return layer.ask_to_turn_on(id, reply);
        }
        cmd::ENABLE | cmd::DISABLE => return layer.pause(id, command == cmd::DISABLE, reply),
        cmd::GRANT => {
            let found = layer.find(id);
            if let Some((id, path)) = &found {
                layer.claim_new(id, path);
            }
            let id = found.as_ref().map_or(id, |(id, _)| id.as_str());
            let granted = layer
                .perms
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .grant(id, capability);
            match granted {
                // The server decides at each call: no need to stop the plugin.
                Ok(())
                    if let Some(other) = called(capability)
                        && let Some(guest) =
                            layer.guest(id).filter(|g| g.status() != GuestStatus::Red) =>
                {
                    layer.tell_rights(&guest);
                    reply.send(&text::may_call(id, other));
                }
                Ok(()) => {
                    reply.send(&text::granted(id, capability));
                    layer.defer(Action::Reload(Some(id.to_owned()), reply));
                }
                Err(e) => {
                    reply.send(&text::error(&format!("{e}.")));
                    return false;
                }
            }
        }
        cmd::APPROVE => {
            if let Err(e) = approve(layer, id, reply) {
                reply.send(&text::error(&format!("{e}.")));
                return false;
            }
        }
        _ => return false,
    }
    true
}

/// Gives the id a waiting file wants to that file and loads it.
fn approve(layer: &Layer, name: &str, reply: Reply) -> Result<(), String> {
    let mut files = layer.files.lock().unwrap_or_else(PoisonError::into_inner);
    let waiting = files.waiting.iter();
    let found = waiting
        .clone()
        .find(|w| crate::files::stem(&w.path) == name)
        .or_else(|| waiting.clone().find(|w| w.id == name))
        .cloned()
        .ok_or_else(|| format!("No plugin file {name} waits for an approval"))?;
    if layer.guest(&found.id).is_some_and(|g| g.file != found.path) {
        return Err(format!(
            "The id {id} is in use, remove its file and run /wasm reload {id} first",
            id = found.id
        ));
    }
    // What the operator saw, not what the file became since.
    let bytes = layer.read_file(&found.path)?;
    if crate::sha256_hex(&bytes) != found.sha256 {
        return Err(format!(
            "{name} changed since, run /wasm reload {name} and look again"
        ));
    }
    files.approve(&found)?;
    drop(files);
    reply.send(&text::approved(name, &found.id));
    layer.defer(Action::Load(found.path, reply));
    Ok(())
}

unsafe extern "C" fn suggest(
    _user: *mut c_void,
    _ctx: Ctx,
    request: *const SuggestRequest,
    sink: *const ListSink<Str>,
) -> Status {
    // SAFETY: the host's request and sink, valid during the call.
    let (Some(req), Some(sink), Some(layer)) = (
        unsafe { request.as_ref() },
        unsafe { sink.as_ref() },
        crate::layer(),
    ) else {
        return status::INVALID_ARGUMENT;
    };
    // SAFETY: as above.
    let typed = unsafe { crate::rt::string(req.remaining) };
    let names: Vec<String> = match req.provider {
        sug::ENABLED => with_status(layer, GuestStatus::Enabled),
        sug::DISABLED => {
            let mut ids = with_status(layer, GuestStatus::Disabled);
            ids.extend(layer.switches.all_off());
            ids
        }
        sug::FILES => {
            let files = layer.not_loaded().into_iter();
            let mut ids: Vec<String> = files.map(|(name, _)| name).collect();
            ids.extend(loaded(layer).iter().map(|g| g.id.clone()));
            ids.sort();
            ids.dedup();
            ids
        }
        sug::WAITING => {
            let files = layer.files.lock().unwrap_or_else(PoisonError::into_inner);
            let waiting = files.waiting.iter();
            waiting.map(|w| crate::files::stem(&w.path)).collect()
        }
        sug::CAPABILITIES => {
            let name = arg_text(req.args, "plugin");
            let id = layer.find(&name).map_or(name, |(id, _)| id);
            let perms = layer.perms.lock().unwrap_or_else(PoisonError::into_inner);
            let mut caps: Vec<String> = soulshale_wasm_manifest::CAPABILITIES
                .iter()
                .filter(|(_, _, cap, d)| *d && !perms.granted(&id, cap))
                .map(|(_, _, cap, _)| (*cap).to_owned())
                .collect();
            let calls = crate::function::callable(layer).into_iter();
            caps.extend(calls.filter(|cap| !perms.granted(&id, cap)));
            // Only for who looks for them: there are as many as plugins.
            if typed.starts_with(READ) || (!typed.is_empty() && READ.starts_with(&typed)) {
                let folders = crate::others::readable(&layer.dir).into_iter();
                caps.extend(folders.filter(|cap| !perms.granted(&id, cap)));
            }
            caps.sort();
            caps.dedup();
            caps
        }
        _ => Vec::new(),
    };
    for name in names.iter().filter(|n| n.starts_with(typed.as_str())) {
        let s = Str::new(name);
        // SAFETY: the host's sink; the string lives during the push.
        unsafe { (sink.push)(sink.state, &raw const s) };
    }
    status::OK
}

fn with_status(layer: &Layer, status: GuestStatus) -> Vec<String> {
    let guests = loaded(layer);
    let with = guests.iter().filter(|g| g.status() == status);
    with.map(|g| g.id.clone()).collect()
}

pub(crate) fn loaded(layer: &Layer) -> Vec<Arc<Guest>> {
    layer
        .guests
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// The texts of `/wasm`, in the look of everything Soulshale says in the chat: the layer's name
/// in front (the console's log line names it already), text grey, values white, refusals red with
/// the wrong word underlined, gold what can be clicked.
pub mod text {
    use std::fmt::Write as _;
    use std::sync::PoisonError;
    use std::sync::atomic::Ordering;

    use super::{Layer, loaded};
    use soulshale_wasm_manifest::{Manifest, called};

    use crate::guest::{Guest, Status as GuestStatus};

    /// The name in front of a message.
    const NAME: &str = "WebAssembly";
    /// The name, and what can be clicked or typed.
    const ACCENT: &str = "#e6b04a";
    /// `»` and `·`.
    const MARKS: &str = "dark_gray";
    const TEXT: &str = "gray";
    const VALUE: &str = "white";
    const ERROR: &str = "red";

    /// A part of a text.
    #[derive(Debug, Default)]
    struct Part {
        text: String,
        color: &'static str,
        underlined: bool,
        hover: Option<String>,
        click: Option<(&'static str, String)>,
    }

    /// A coloured text with hover texts and clicks; plain for the console.
    #[derive(Debug, Default)]
    pub struct Msg {
        parts: Vec<Part>,
    }

    fn escape(s: &str, out: &mut String) {
        out.push('"');
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                c if (c as u32) < 0x20 => {
                    let _ = write!(out, "\\u{:04x}", c as u32);
                }
                c => out.push(c),
            }
        }
        out.push('"');
    }

    /// Grey text.
    pub fn note(text: &str) -> Msg {
        Msg::default().text(text)
    }

    /// A refusal or mistake.
    pub fn error(text: &str) -> Msg {
        Msg::default().error(text)
    }

    /// The title of an answer of several lines.
    fn title(text: &str) -> Msg {
        Msg::default().value(text)
    }

    impl Msg {
        fn part(mut self, text: &str, color: &'static str) -> Msg {
            self.parts.push(Part {
                text: text.to_owned(),
                color,
                ..Part::default()
            });
            self
        }

        /// Adds grey text.
        pub fn text(self, text: &str) -> Msg {
            self.part(text, TEXT)
        }

        /// Adds a number, a name or a place.
        pub fn value(self, text: &str) -> Msg {
            self.part(text, VALUE)
        }

        /// Adds a value that is red when it is a problem.
        fn measured(self, text: &str, problem: bool) -> Msg {
            self.part(text, if problem { ERROR } else { VALUE })
        }

        /// Adds what went wrong.
        pub fn error(self, text: &str) -> Msg {
            self.part(text, ERROR)
        }

        /// Adds the wrong word of a mistake.
        fn faulty(mut self, word: &str) -> Msg {
            self = self.part(word, ERROR);
            if let Some(p) = self.parts.last_mut() {
                p.underlined = true;
            }
            self
        }

        /// Adds ` · ` between two parts of a line.
        fn dot(self) -> Msg {
            self.part(" · ", MARKS)
        }

        /// Starts a line below the first one.
        fn line(self) -> Msg {
            self.part("\n  ", TEXT)
        }

        /// Gives the last part a hover text.
        fn hover(mut self, hover: &str) -> Msg {
            if let Some(p) = self.parts.last_mut() {
                p.hover = Some(hover.to_owned());
            }
            self
        }

        fn click(mut self, label: &str, action: &'static str, command: &str, what: &str) -> Msg {
            self = self.part(label, ACCENT).hover(what);
            if let Some(p) = self.parts.last_mut() {
                p.click = Some((action, command.to_owned()));
            }
            self
        }

        /// Adds a click that runs a command which only shows something.
        fn run(self, label: &str, command: &str, what: &str) -> Msg {
            self.click(label, "run_command", command, what)
        }

        /// Adds a click that puts a command into the chat field: for all that changes something.
        fn fill(self, label: &str, command: &str) -> Msg {
            self.click(
                label,
                "suggest_command",
                command,
                &format!("Fills in {command}"),
            )
        }

        /// The text without colours.
        pub fn plain(&self) -> String {
            self.parts.iter().map(|p| p.text.as_str()).collect()
        }

        /// The message to a player as a JSON text component: the name in front.
        pub fn said(&self) -> String {
            let front = Msg::default().part(NAME, ACCENT).part(" » ", MARKS);
            let mut out = String::from("{\"text\":\"\",\"extra\":[");
            for (i, p) in front.parts.iter().chain(&self.parts).enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str("{\"text\":");
                escape(&p.text, &mut out);
                let _ = write!(out, ",\"color\":\"{}\"", p.color);
                if p.underlined {
                    out.push_str(",\"underlined\":true");
                }
                if let Some(h) = &p.hover {
                    out.push_str(",\"hover_event\":{\"action\":\"show_text\",\"value\":{\"text\":");
                    escape(h, &mut out);
                    let _ = write!(out, ",\"color\":\"{TEXT}\"}}}}");
                }
                if let Some((action, command)) = &p.click {
                    let _ = write!(
                        out,
                        ",\"click_event\":{{\"action\":\"{action}\",\"command\":"
                    );
                    escape(command, &mut out);
                    out.push('}');
                }
                out.push('}');
            }
            out.push_str("]}");
            out
        }
    }

    fn problem(s: GuestStatus) -> bool {
        matches!(s, GuestStatus::Red | GuestStatus::Removed)
    }

    /// `/wasm list`.
    pub fn list(layer: &Layer) -> Msg {
        let guests = loaded(layer);
        let not_loaded = layer.not_loaded();
        let mut msg = title(&format!("WebAssembly plugins: {}", guests.len()));
        if guests.is_empty() && not_loaded.is_empty() {
            return msg
                .line()
                .text("Put components into ")
                .value(&layer.dir.display().to_string())
                .text(".");
        }
        for g in &guests {
            let s = g.status();
            msg = msg
                .line()
                .run(
                    &g.id,
                    &format!("/wasm info {}", g.id),
                    &format!("{}\nClick for details", g.manifest.name),
                )
                .dot()
                .value(&g.manifest.version)
                .dot()
                .measured(s.name(), problem(s));
        }
        for (id, path) in not_loaded {
            msg = msg.line().value(&id).dot();
            msg = if layer.switches.is_off(&id) {
                msg.value("turned off")
                    .dot()
                    .fill("enable", &format!("/wasm enable {id}"))
            } else {
                msg.error("not loaded")
                    .hover(&format!(
                        "{}\nThe log says why",
                        path.file_name().unwrap_or_default().display()
                    ))
                    .dot()
                    .fill("load", &format!("/wasm reload {id}"))
            };
        }
        msg
    }

    fn row(msg: Msg, key: &str, value: &str) -> Msg {
        msg.line().text(&format!("{key}: ")).value(value)
    }

    fn ms(ns: u64) -> String {
        format!("{:.1} ms", ns as f64 / 1e6)
    }

    /// `/wasm info <id>`.
    pub fn info(layer: &Layer, id: &str) -> Msg {
        let Some(g) = layer.guest(id) else {
            return file_info(layer, id);
        };
        let s = g.status();
        let m = &g.manifest;
        let mut msg = title(&format!("{} {}", m.name, m.version));
        msg = row(msg, "Id", &g.id);
        msg = msg.line().text("State: ").measured(s.name(), problem(s));
        if let Some(c) = g
            .crash
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            let first = c.lines().next().unwrap_or_default();
            msg = msg.line().text("Crash: ").error(first).hover(c);
        }
        if !m.description.is_empty() {
            msg = row(msg, "About", &m.description);
        }
        msg =
            row(msg, "File", &g.file.display().to_string()).hover(&format!("SHA-256 {}", g.sha256));
        let (instances, memory) = g.memory();
        msg = row(msg, "Instances", &instances.to_string())
            .dot()
            .text(if g.per_owner() {
                "one per owner"
            } else {
                "shared"
            });
        msg = row(
            msg,
            "Memory",
            &format!("{:.1} MiB", memory as f64 / 1048576.0),
        )
        .text(" of ")
        .value(&format!("{} MiB", g.limits.memory >> 20));
        msg = row(msg, "Deadlines", &format!("{} ms", g.limits.tick.0))
            .hover("Of callbacks on world threads; load, enable and global tasks get 1 s and 10 s")
            .text(" warns")
            .dot()
            .value(&format!("{} ms", g.limits.tick.1))
            .text(" stops it");
        let st = &g.stats;
        let count = |n: &std::sync::atomic::AtomicU64| n.load(Ordering::Relaxed).to_string();
        msg = row(msg, "Calls", &count(&st.calls))
            .dot()
            .value(&ms(st.time_ns.load(Ordering::Relaxed)))
            .text(" in them")
            .dot()
            .value(&count(&st.host_calls))
            .text(" host calls");
        msg = row(msg, "Skipped", &count(&st.reentry))
            .hover(
                "Re-entries: a callback of the plugin while it runs on the same thread is skipped",
            )
            .text(" re-entries")
            .dot()
            .value(&count(&st.refused))
            .text(" refused")
            .dot()
            .value(&count(&st.other_owner))
            .text(" of other owners")
            .dot()
            .value(&count(&st.soft))
            .text(" soft deadlines");
        let (shared, owners) = layer.domains.waited();
        msg = row(msg, "Lock wait of all plugins", &ms(shared))
            .text(" shared")
            .dot()
            .value(&ms(owners))
            .text(" per owner");
        msg = row(msg, "Handles", &g.handles().to_string());
        caps(msg, layer, &g.id, m, Some(&g))
    }

    fn caps(mut msg: Msg, layer: &Layer, id: &str, m: &Manifest, g: Option<&Guest>) -> Msg {
        // What the operator grants besides is not in the manifest.
        let mut requested = m.permissions.clone();
        requested.extend(g.into_iter().flat_map(|g| g.granted.clone()));
        let perms = layer.perms.lock().unwrap_or_else(PoisonError::into_inner);
        requested.extend(perms.rights(id, &[]));
        requested.sort();
        requested.dedup();
        let has = |cap: &String| match g {
            Some(g) if called(cap).is_none() => g.granted.contains(cap),
            _ => perms.granted(id, cap),
        };
        let (mut granted, mut missing) = (Vec::new(), Vec::new());
        for cap in &requested {
            let calls = called(cap);
            let functions = soulshale_wasm_manifest::functions_of(cap).join(", ");
            let dangerous = soulshale_wasm_manifest::dangerous(cap);
            let hover = format!(
                "{}{}",
                if dangerous {
                    "Dangerous, granted only by the operator\n"
                } else {
                    ""
                },
                if let Some(other) = calls {
                    format!("Every function of {other}")
                } else if let Some(folder) = soulshale_wasm_manifest::read_folder(cap) {
                    format!("Every file in plugins/{folder}, also passwords and keys in it")
                } else if functions.is_empty() {
                    "Its own folder /data".to_owned()
                } else {
                    functions
                }
            );
            if has(cap) {
                granted.push((cap, hover));
            } else {
                missing.push((cap, hover));
            }
        }
        if !granted.is_empty() {
            msg = msg.line().text("Granted: ");
            for (i, (cap, hover)) in granted.iter().enumerate() {
                if i > 0 {
                    msg = msg.dot();
                }
                msg = msg.value(cap).hover(hover);
            }
        }
        if !missing.is_empty() {
            msg = msg.line().text("Not granted: ");
            for (i, (cap, hover)) in missing.iter().enumerate() {
                if i > 0 {
                    msg = msg.dot();
                }
                let command = format!("/wasm grant {id} {cap}");
                msg = msg
                    .fill(cap, &command)
                    .hover(&format!("{hover}\nFills in {command}"));
            }
        }
        let optional = m.optional_permissions.iter();
        let mut optional = optional
            .filter(|(cap, _)| soulshale_wasm_manifest::known(cap))
            .peekable();
        if optional.peek().is_some() {
            msg = msg
                .line()
                .text("Optional, in the author's words:")
                .hover("The plugin runs without them. Grant one only if you want what it is for");
        }
        for (cap, reason) in optional {
            msg = msg.line().text("  ");
            msg = if has(cap) {
                msg.value(cap).dot().text("granted")
            } else {
                let command = format!("/wasm grant {id} {cap}");
                let why = soulshale_wasm_manifest::warning(cap).unwrap_or_default();
                msg.fill(cap, &command)
                    .hover(format!("{why}\nFills in {command}").trim_start())
                    .dot()
                    .text("not granted")
            };
            msg = msg.dot().text(reason);
        }
        msg
    }

    /// `/wasm info` of a file that is not loaded.
    fn file_info(layer: &Layer, name: &str) -> Msg {
        let Some((id, path)) = layer.find(name) else {
            return unknown(name);
        };
        let manifest = layer
            .read_file(&path)
            .and_then(|b| soulshale_wasm_manifest::read(&b))
            .and_then(|c| c.manifest.unwrap_or_else(|| Err("not packed".to_owned())));
        let msg = title(&id).line().text("State: ");
        let mut msg = if layer.switches.is_off(&id) {
            msg.value("turned off")
                .dot()
                .fill("enable", &format!("/wasm enable {id}"))
        } else {
            msg.error("not loaded")
                .dot()
                .fill("load", &format!("/wasm reload {name}"))
        };
        msg = row(msg, "File", &path.display().to_string());
        match manifest {
            Ok(m) => caps(msg, layer, &id, &crate::tidy(m), None),
            Err(e) => msg.line().text("Manifest: ").error(&e),
        }
    }

    /// An unknown id.
    pub fn unknown(id: &str) -> Msg {
        error("There is no WebAssembly plugin ")
            .faulty(id)
            .error(".")
            .text(" ")
            .run("/wasm list", "/wasm list", "Click to show the plugins")
            .text(" shows them.")
    }

    /// A guest was loaded.
    pub fn started(g: &Guest) -> Msg {
        note("")
            .value(&format!("{} {}", g.manifest.name, g.manifest.version))
            .text(&format!(" is {}", g.status().name()))
            .dot()
            .run("info", &format!("/wasm info {}", g.id), "Click for details")
    }

    /// A guest runs again.
    pub fn resumed(id: &str) -> Msg {
        note("").value(id).text(" is enabled.")
    }

    /// A guest has the state already that was asked for.
    pub fn already(id: &str, state: GuestStatus) -> Msg {
        error(&format!("{id} is {} already.", state.name()))
    }

    /// A guest is off until the next start.
    pub fn paused(id: &str) -> Msg {
        note("")
            .value(id)
            .text(" is disabled until the next start")
            .dot()
            .fill(
                "keep it off",
                &format!("/soulshale plugins disable wasm:{id}"),
            )
    }

    /// A guest is off until somebody turns it on.
    pub fn turned_off(id: &str) -> Msg {
        note("")
            .value(id)
            .text(" is disabled and stays off, also after a restart, until you enable it")
            .dot()
            .fill("enable", &format!("/soulshale plugins enable wasm:{id}"))
    }

    /// A guest could not be loaded.
    pub fn failed(id: &str, why: &str) -> Msg {
        error(&format!("{id} did not load: "))
            .error(why.lines().next().unwrap_or_default())
            .hover(why)
    }

    /// A guest's command could not run.
    pub fn not_run(id: &str, why: &str) -> Msg {
        error(&format!("{id} did not run the command: {why}"))
    }

    /// A guest's file is gone.
    pub fn removed(id: &str, was_loaded: bool) -> Msg {
        if was_loaded {
            note("").value(id).text(" is removed, its file is gone.")
        } else {
            error("There is no file for ").faulty(id).error(".")
        }
    }

    /// An id was given to a file.
    pub fn approved(file: &str, id: &str) -> Msg {
        note("")
            .value(file)
            .text(" has the id ")
            .value(id)
            .text(" now and is loaded.")
    }

    /// The answer to a grant of another plugin's functions.
    pub fn may_call(id: &str, other: &str) -> Msg {
        note("")
            .value(id)
            .text(" may call every function of ")
            .value(other)
            .text(" now.")
    }

    /// The answer to a grant.
    pub fn granted(id: &str, cap: &str) -> Msg {
        let msg = note("Granted ")
            .value(cap)
            .text(" to ")
            .value(id)
            .text(", it is reloaded.");
        match soulshale_wasm_manifest::warning(cap) {
            Some(why) => msg.line().text(&format!("{why}.")),
            None => msg,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn messages_have_the_name_once_and_mark_mistakes() {
            let msg = title("Shop 1.0").line().text("State: ").value("enabled");
            assert_eq!(msg.plain(), "Shop 1.0\n  State: enabled");
            assert_eq!(msg.said().matches("WebAssembly").count(), 1);
            let unknown = unknown("shpo").said();
            assert!(
                unknown.contains(r#""text":"shpo","color":"red","underlined":true"#),
                "{unknown}"
            );
            assert!(
                unknown.contains(r##""text":"/wasm list","color":"#e6b04a""##),
                "{unknown}"
            );
        }
    }
}
