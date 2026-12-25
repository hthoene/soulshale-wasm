//! `/wasm`: list, info, reload, enable, disable, grant and approve, with coloured texts, hover, click
//! and tab completion.

use core::ffi::c_void;
use std::sync::{Arc, PoisonError};

use soulshale_abi::commands::{
    CommandInvocation, CommandNode, CommandSpec, Sender, SuggestRequest, arg, node, node_index,
    sender,
};
use soulshale_abi::{Ctx, Items, ListSink, Status, Str, Text, Uuid, status};

use soulshale_wasm_manifest::called_plugin;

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
        // SAFETY: the caller's promise.
        match unsafe { sender.as_ref() } {
            Some(s) if s.size as usize >= size_of::<Sender>() && s.kind == sender::PLAYER => {
                Reply::Player(s.entity)
            }
            _ => Reply::Console,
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
                    let json = msg.json();
                    // SAFETY: the host's table; the text lives during the call.
                    let _ = unsafe { (players.send_message)(layer.id, *uuid, Text::json(&json)) };
                }
            }
        }
    }
}

/// The status of a guest's command that ended with `r`. When the guest could not run it, its
/// sender learns why: the server only says that the command failed.
pub fn ran(user: *mut c_void, invocation: *const CommandInvocation, r: Result<(), Fail>) -> Status {
    if let Err(fail) = &r
        && (fail.skipped || fail.refused)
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
            reply.send(&text::Msg::new().t("The command failed (see the log).", "red"));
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
            reply.send(&text::Msg::new().t("Reloading every WebAssembly plugin…", "gray"));
            layer.defer(Action::Reload(None, reply));
        }
        cmd::RELOAD => {
            if layer.guest(id).is_none() && layer.find(id).is_none() {
                reply.send(&text::unknown(id));
                return false;
            }
            reply.send(&text::Msg::new().t(&format!("Reloading {id}…"), "gray"));
            layer.defer(Action::Reload(Some(id.to_owned()), reply));
        }
        cmd::ENABLE if layer.guest(id).is_none() && layer.switches.is_off(id) => {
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
                    if let Some(other) = called_plugin(capability)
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
                    reply.send(&text::Msg::new().t(&e, "red"));
                    return false;
                }
            }
        }
        cmd::APPROVE => {
            if let Err(e) = approve(layer, id, reply) {
                reply.send(&text::Msg::new().t(&e, "red"));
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
            "The id {id} is in use; remove its file and run /wasm reload {id} first",
            id = found.id
        ));
    }
    // What the operator saw, not what the file became since.
    let bytes = layer.read_file(&found.path)?;
    if crate::sha256_hex(&bytes) != found.sha256 {
        return Err(format!(
            "{name} changed since; run /wasm reload {name} and look again"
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

/// The texts of `/wasm`.
pub mod text {
    use std::fmt::Write as _;
    use std::sync::PoisonError;
    use std::sync::atomic::Ordering;

    use super::{Layer, loaded};
    use soulshale_wasm_manifest::{Manifest, called_plugin};

    use crate::guest::{Guest, Status as GuestStatus};

    /// A part of a text.
    #[derive(Debug, Default)]
    struct Part {
        text: String,
        color: &'static str,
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

    impl Msg {
        /// An empty text.
        pub fn new() -> Msg {
            Msg::default()
        }

        /// Adds a part in a colour.
        pub fn t(mut self, text: &str, color: &'static str) -> Msg {
            self.parts.push(Part {
                text: text.to_owned(),
                color,
                ..Part::default()
            });
            self
        }

        /// Gives the last part a hover text.
        pub fn hover(mut self, hover: &str) -> Msg {
            if let Some(p) = self.parts.last_mut() {
                p.hover = Some(hover.to_owned());
            }
            self
        }

        /// Makes the last part run a command when clicked.
        pub fn run(mut self, command: &str) -> Msg {
            if let Some(p) = self.parts.last_mut() {
                p.click = Some(("run_command", command.to_owned()));
            }
            self
        }

        /// Makes the last part put a command into the chat when clicked.
        pub fn suggest(mut self, command: &str) -> Msg {
            if let Some(p) = self.parts.last_mut() {
                p.click = Some(("suggest_command", command.to_owned()));
            }
            self
        }

        /// The text without colours.
        pub fn plain(&self) -> String {
            self.parts.iter().map(|p| p.text.as_str()).collect()
        }

        /// The text as a JSON text component.
        pub fn json(&self) -> String {
            let mut out = String::from("{\"text\":\"\",\"extra\":[");
            for (i, p) in self.parts.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str("{\"text\":");
                escape(&p.text, &mut out);
                let _ = write!(out, ",\"color\":\"{}\"", p.color);
                if let Some(h) = &p.hover {
                    out.push_str(",\"hover_event\":{\"action\":\"show_text\",\"value\":");
                    escape(h, &mut out);
                    out.push('}');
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

    fn color(s: GuestStatus) -> &'static str {
        match s {
            GuestStatus::Enabled => "green",
            GuestStatus::Loading => "yellow",
            GuestStatus::Disabled => "gray",
            GuestStatus::Red | GuestStatus::Removed => "red",
        }
    }

    /// `/wasm list`.
    pub fn list(layer: &Layer) -> Msg {
        let guests = loaded(layer);
        let mut msg = Msg::new().t(&format!("WebAssembly plugins ({}): ", guests.len()), "gold");
        let mut first = true;
        for g in &guests {
            if !first {
                msg = msg.t(", ", "gray");
            }
            first = false;
            let s = g.status();
            msg = msg
                .t(&g.id, color(s))
                .hover(&format!(
                    "{} {}\n{}\nClick for details",
                    g.manifest.name,
                    g.manifest.version,
                    s.name()
                ))
                .run(&format!("/wasm info {}", g.id));
        }
        for (id, path) in layer.not_loaded() {
            if !first {
                msg = msg.t(", ", "gray");
            }
            first = false;
            if layer.switches.is_off(&id) {
                msg = msg
                    .t(&id, "dark_gray")
                    .hover("Turned off\nClick to turn it on")
                    .run(&format!("/wasm enable {id}"));
                continue;
            }
            msg = msg
                .t(&id, "dark_red")
                .hover(&format!(
                    "{}\nNot loaded (the log says why)\nClick to load it",
                    path.file_name().unwrap_or_default().display()
                ))
                .run(&format!("/wasm reload {id}"));
        }
        if first {
            msg = msg.t(
                &format!("none (put components into {})", layer.dir.display()),
                "gray",
            );
        }
        msg
    }

    fn row(msg: Msg, key: &str, value: &str, color: &'static str) -> Msg {
        msg.t(&format!("\n  {key}: "), "gray").t(value, color)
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
        let mut msg = Msg::new()
            .t(&format!("{} {}", m.name, m.version), "gold")
            .t(&format!(" ({})", g.id), "gray");
        msg = row(msg, "State", s.name(), color(s));
        if let Some(c) = g
            .crash
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            let first = c.lines().next().unwrap_or_default();
            msg = row(msg, "Crash", first, "red").hover(c);
        }
        if !m.description.is_empty() {
            msg = row(msg, "About", &m.description, "white");
        }
        msg = row(msg, "File", &g.file.display().to_string(), "white")
            .hover(&format!("SHA-256 {}", g.sha256));
        let (instances, memory) = g.memory();
        let threading = if g.per_owner() {
            "one instance per owner"
        } else {
            "shared"
        };
        msg = row(
            msg,
            "Instances",
            &format!("{instances} ({threading})"),
            "white",
        );
        msg = row(
            msg,
            "Memory",
            &format!(
                "{:.1} of {} MiB",
                memory as f64 / 1048576.0,
                g.limits.memory >> 20
            ),
            "white",
        );
        msg = row(
            msg,
            "Deadlines",
            &format!(
                "{} ms warns, {} ms stops it",
                g.limits.tick.0, g.limits.tick.1
            ),
            "white",
        )
        .hover("Of callbacks on world threads; load, enable and global tasks get 1 s and 10 s");
        let st = &g.stats;
        msg = row(
            msg,
            "Calls",
            &format!(
                "{} ({} in them), {} host calls",
                st.calls.load(Ordering::Relaxed),
                ms(st.time_ns.load(Ordering::Relaxed)),
                st.host_calls.load(Ordering::Relaxed)
            ),
            "white",
        );
        msg = row(
            msg,
            "Skipped",
            &format!(
                "{} re-entries, {} refused, {} of other owners, {} soft deadlines",
                st.reentry.load(Ordering::Relaxed),
                st.refused.load(Ordering::Relaxed),
                st.other_owner.load(Ordering::Relaxed),
                st.soft.load(Ordering::Relaxed)
            ),
            "white",
        )
        .hover("Re-entries: a callback of the plugin while it runs on the same thread is skipped");
        let (shared, owners) = layer.domains.waited();
        msg = row(
            msg,
            "Lock wait (all plugins)",
            &format!("{} shared, {} per owner", ms(shared), ms(owners)),
            "white",
        );
        msg = row(msg, "Handles", &g.handles().to_string(), "white");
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
            Some(g) if called_plugin(cap).is_none() => g.granted.contains(cap),
            _ => perms.granted(id, cap),
        };
        msg = msg.t("\n  Capabilities: ", "gray");
        for (i, cap) in requested.iter().enumerate() {
            if i > 0 {
                msg = msg.t(" ", "gray");
            }
            let calls = called_plugin(cap);
            let granted = has(cap);
            let dangerous = soulshale_wasm_manifest::dangerous(cap);
            let functions = soulshale_wasm_manifest::functions_of(cap).join(", ");
            let hover = format!(
                "{}{}\n{}",
                if granted { "Granted" } else { "Not granted" },
                if dangerous {
                    " (dangerous: granted only by the operator)"
                } else {
                    ""
                },
                if let Some(other) = calls {
                    format!("Every function of the plugin {other}")
                } else if functions.is_empty() {
                    "Its own folder /data".to_owned()
                } else {
                    functions
                }
            );
            let c = match (granted, dangerous) {
                (true, true) => "gold",
                (true, false) => "green",
                (false, _) => "red",
            };
            msg = msg.t(cap, c).hover(&hover);
            if !granted {
                msg = msg.suggest(&format!("/wasm grant {id} {cap}"));
            }
        }
        let optional = m.optional_permissions.iter();
        let mut optional = optional
            .filter(|(cap, _)| soulshale_wasm_manifest::known(cap))
            .peekable();
        if optional.peek().is_some() {
            msg = msg
                .t("\n  Optional, in the author's words:", "gray")
                .hover("The plugin runs without them. Grant one only if you want what it is for");
        }
        for (cap, reason) in optional {
            msg = msg.t("\n    ", "gray");
            msg = if has(cap) {
                msg.t(&format!("{cap} (granted)"), "green")
            } else {
                msg.t(&format!("{cap} (not granted)"), "yellow")
                    .suggest(&format!("/wasm grant {id} {cap}"))
            };
            msg = msg.t(&format!(": {reason}"), "white");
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
        let msg = Msg::new().t(&id, "gold");
        let mut msg = if layer.switches.is_off(&id) {
            msg.t(" is turned off", "gray")
                .t(" [enable]", "aqua")
                .run(&format!("/wasm enable {id}"))
        } else {
            msg.t(" is not loaded", "red")
                .t(" [load]", "aqua")
                .run(&format!("/wasm reload {name}"))
        };
        msg = row(msg, "File", &path.display().to_string(), "white");
        match manifest {
            Ok(m) => caps(msg, layer, &id, &crate::tidy(m), None),
            Err(e) => row(msg, "Manifest", &e, "red"),
        }
    }

    /// An unknown id.
    pub fn unknown(id: &str) -> Msg {
        Msg::new()
            .t(&format!("There is no WebAssembly plugin {id}. "), "red")
            .t("[list]", "aqua")
            .run("/wasm list")
    }

    /// A guest was loaded.
    pub fn started(g: &Guest) -> Msg {
        Msg::new()
            .t(
                &format!("{} {} ", g.manifest.name, g.manifest.version),
                "green",
            )
            .t(&format!("is {}", g.status().name()), "green")
            .t(" [info]", "aqua")
            .run(&format!("/wasm info {}", g.id))
    }

    /// A guest is off until the next start.
    pub fn paused(id: &str) -> Msg {
        Msg::new()
            .t(&format!("{id} is disabled until the next start"), "gray")
            .t(" [keep it off]", "aqua")
            .hover("It stays off after a restart too")
            .suggest(&format!("/soulshale plugins disable wasm:{id}"))
    }

    /// A guest is off until somebody turns it on.
    pub fn turned_off(id: &str) -> Msg {
        Msg::new()
            .t(
                &format!(
                    "{id} is disabled. It stays off, also after a restart, until you enable it"
                ),
                "green",
            )
            .t(" [enable]", "aqua")
            .suggest(&format!("/soulshale plugins enable wasm:{id}"))
    }

    /// A guest could not be loaded.
    pub fn failed(id: &str, why: &str) -> Msg {
        Msg::new()
            .t(&format!("{id} did not load: "), "red")
            .t(why.lines().next().unwrap_or_default(), "white")
            .hover(why)
    }

    /// A guest's command could not run.
    pub fn not_run(id: &str, why: &str) -> Msg {
        Msg::new().t(&format!("{id} did not run the command: {why}"), "red")
    }

    /// A guest's file is gone.
    pub fn removed(id: &str, was_loaded: bool) -> Msg {
        Msg::new().t(
            &if was_loaded {
                format!("{id} is removed (its file is gone)")
            } else {
                format!("There is no file for {id}")
            },
            "yellow",
        )
    }

    /// An id was given to a file.
    pub fn approved(file: &str, id: &str) -> Msg {
        Msg::new()
            .t(&format!("{file} has the id {id} now"), "green")
            .t("; loading it…", "gray")
    }

    /// The answer to a grant of another plugin's functions.
    pub fn may_call(id: &str, other: &str) -> Msg {
        Msg::new().t(
            &format!("{id} may call every function of {other} now"),
            "green",
        )
    }

    /// The answer to a grant.
    pub fn granted(id: &str, cap: &str) -> Msg {
        Msg::new()
            .t(&format!("Granted {cap} to {id}"), "green")
            .t("; reloading it…", "gray")
    }
}
