//! The host glue: the WIT types as wasmtime component types, their conversions, the linker
//! functions that call the native tables, the trampolines of guest callbacks and the event
//! dispatch.
//!
//! The output is `include!`d by the layer's `glue` module, which brings the runtime's names
//! into scope: `rt`, `Convert`, `Cx`, `Fail`, `State`, `Entry`, and the wasmtime types.

use std::fmt::Write as _;

use crate::caps::{COMMAND_LINES, GUARDED, GUARDED_CANCELS, GUARDED_EVENTS, GUARDED_OUTS};
use crate::later::{LaterInput, LaterList};
use crate::model::{
    Callback, CbKind, CbParam, CbRet, Function, Interface, Model, OutFn, OutRecord, Param,
    ParamKind, Ty,
};
use crate::names::{kebab, raw_ident, rust_camel, rust_snake};
use crate::rust::{Gen, Side, field};
use crate::wit;

/// Functions the layer answers itself instead of calling the native table.
const OVERRIDES: &[(&str, &str, &str)] = &[
    (
        "soulshale.lifecycle",
        "data_dir",
        "Ok(\"/data\".to_owned())",
    ),
    // The server forgets the guests before the last save: the layer hears of it for them.
    (
        "soulshale.lifecycle",
        "after_last_save",
        "crate::last_save::ask(cx, w_spec.done, w_spec.user)",
    ),
];

/// The callback that runs a function other plugins call.
const FUNCTION: &str = "FunctionFn";

/// The callback that sees packets and can replace them.
const PACKET: &str = "PacketFn";

/// The callbacks that tell once how a job of the guest ended, with their records: a guest that is
/// busy gets a copy later.
pub const ENDS: &[(&str, &str)] = &[
    ("PackCheckDoneFn", "PackCheckDone"),
    ("ProfileLookupDoneFn", "ProfileLookupDone"),
    ("TrimDoneFn", "TrimDone"),
    ("TrimPlacesDoneFn", "TrimPlacesDone"),
];

/// The callbacks that only tell the guest something: skipping one is no failure. Every other one
/// answers its caller, who must not take a skipped call for an answer.
const TOLD: &[&str] = &[
    "ChatRenderFn",
    "ClickCallbackFn",
    "HttpFn",
    "PacketFn",
    "ReplyFn",
    "TaskFn",
    "TransactionFn",
];

/// The callbacks that fail when a tick waits for too long until the guest is free: their callers
/// go on without an answer. Every other one waits (the data of players, what is told once).
const MAY_FAIL: &[&str] = &[
    "CommandFn",
    "EconomyBalanceFn",
    "EconomyChangeFn",
    "EconomyCreateFn",
    "EconomyHasFn",
    "EconomyPayFn",
    "EconomyPaymentStateFn",
    "EconomyTextFn",
    "GroupsListFn",
    "GroupsValueFn",
    "PlaceholderFn",
    "ProtectionAreaFn",
    "ProtectionFn",
    "SuggestFn",
];

/// What the layer checks and counts of a guest besides the call: `(interface, function, before, after)`.
/// The server's memory a guest causes has a limit like its own (`rt::Cx::room`).
const COUNTED: &[(&str, &str, &str, &str)] = &[
    (
        "soulshale.interop",
        "offer",
        "function::says_access(&w_spec)?;",
        "",
    ),
    (
        "soulshale.commands",
        "add",
        "guard::own_names(&w_spec)?;",
        "",
    ),
    (
        "soulshale.data",
        "begin_check_packs",
        "guard::pack_by_id(&w_change)?;\n                cx.room_for_end()?;",
        "",
    ),
    (
        "soulshale.data",
        "reload_packs",
        "guard::pack_by_id(&w_change)?;",
        "",
    ),
    (
        "soulshale.players",
        "begin_lookup_profile",
        "cx.room_for_end()?;",
        "",
    ),
    (
        "soulshale.trim",
        "begin_remove_chosen",
        "cx.room_for_end()?;",
        "",
    ),
    ("soulshale.trim", "begin_restore", "cx.room_for_end()?;", ""),
    ("soulshale.trim", "begin_places", "cx.room_for_end()?;", ""),
    (
        "soulshale.scheduler",
        "schedule",
        "cx.period = w_spec.period_ticks;",
        "",
    ),
    (
        "soulshale.events",
        "subscribe",
        "let mut w_spec = w_spec;\n                guard::subscribed(cx.state, &mut w_spec);",
        "",
    ),
    (
        "soulshale.items",
        "set_component",
        ROOM,
        "cx.weigh(w_stack);",
    ),
    (
        "soulshale.items",
        "set_components",
        ROOM,
        "cx.weigh(w_stack);",
    ),
    ("soulshale.items", "set_data", ROOM, "cx.weigh(w_stack);"),
    (
        "soulshale.inventories",
        "set_container_slot",
        ROOM,
        "cx.weigh_slot(w_container, w_slot, w_stack);",
    ),
    (
        "soulshale.structures",
        "place_begin",
        ROOM,
        "cx.weigh_placement(r, w_template);",
    ),
    (
        "soulshale.bedrock",
        "send_form",
        "",
        "guard::sent_form(cx.state, r);",
    ),
    (
        "soulshale.server",
        "show_on_console",
        "cx.state.log.room(w_text.len().saturating_add(w_log.len()))?;",
        "",
    ),
    (
        "soulshale.chunks",
        "set_force_loaded",
        "cx.hold_chunk(rt::Hold::Forced((w_world.index, w_world.generation), w_x, w_z), w_loaded)?;",
        "",
    ),
    (
        "soulshale.chunks",
        "set_ticket",
        "cx.hold_chunk(rt::Hold::Ticket((w_world.index, w_world.generation), w_x, w_z), w_held)?;",
        "",
    ),
];
const ROOM: &str = "cx.room()?;";

/// The calls that name a value or an attribute modifier the guest keeps on an entity or block entity:
/// `(interface, function, code)`, where the code makes the name the guest's own.
const STORED: &[(&str, &str, &str)] = &[
    (
        "soulshale.entities",
        "data",
        "let w_key = stored::entity_key(cx, t, holder, w_key, stored::Use::Read)?;",
    ),
    (
        "soulshale.entities",
        "set_data",
        "let w_key = stored::entity_key(cx, t, holder, w_key, stored::Use::Set)?;",
    ),
    (
        "soulshale.entities",
        "remove_data",
        "let w_key = stored::entity_key(cx, t, holder, w_key, stored::Use::Remove)?;",
    ),
    (
        "soulshale.blocks",
        "data",
        "let w_key = stored::block_key(cx, t, holder, w_key, stored::Use::Read)?;",
    ),
    (
        "soulshale.blocks",
        "set_data",
        "let w_key = stored::block_key(cx, t, holder, w_key, stored::Use::Set)?;",
    ),
    (
        "soulshale.blocks",
        "remove_data",
        "let w_key = stored::block_key(cx, t, holder, w_key, stored::Use::Remove)?;",
    ),
    ("soulshale.entities", "add_modifier", ADD_MODIFIER),
    ("soulshale.entities", "add_transient_modifier", ADD_MODIFIER),
    (
        "soulshale.entities",
        "remove_modifier",
        "let w_id = stored::modifier_id(cx, t, (holder, w_attribute), w_id, true);",
    ),
];
const ADD_MODIFIER: &str = "let mut w_modifier = w_modifier;\n                w_modifier.id = stored::modifier_id(cx, t, (holder, w_attribute), w_modifier.id, false);";

/// The host glue as Rust source.
///
/// # Errors
/// A shape the glue does not support (e.g. a filled list of records with lists).
pub fn generate(model: &Model) -> Result<String, String> {
    let g = Gen {
        model,
        side: Side::Host,
    };
    let mut out = String::new();
    let _ = writeln!(
        out,
        "// Generated by soulshale-wasm-gen from the Soulshale plugin ABI; do not edit.\n"
    );
    types(&g, &mut out);
    for r in model.records.values() {
        g.record_impl(&mut out, r);
    }
    crate::later::host_types(&g, &mut out);
    crate::packed::host(&g, &mut out);
    tables(model, &mut out);
    exports(&g, &mut out);
    callbacks(&g, &mut out)?;
    trampolines(&g, &mut out)?;
    out_trampolines(&g, &mut out)?;
    events(&g, &mut out);
    actions(model, &mut out)?;
    let _ = writeln!(
        out,
        "/// Links every interface the host offers: granted functions call the native table, the\n/// others answer `DENIED`.\npub fn link(linker: &mut Linker<State>, tables: &Tables, allow: &dyn Fn(&str, &str) -> bool) -> wasmtime::Result<()> {{"
    );
    for i in model.interfaces.iter().filter(|i| !i.excluded()) {
        let _ = writeln!(
            out,
            "    link_{}(linker, tables, allow)?;",
            rust_snake(i.area)
        );
    }
    let _ = writeln!(
        out,
        "    link_event_changes(linker)?;\n    link_later(linker)?;\n    link_outs(linker)\n}}\n"
    );
    event_changes(&g, &mut out);
    crate::later::host(&g, &mut out);
    for i in model.interfaces.iter().filter(|i| !i.excluded()) {
        interface(&g, &mut out, i)?;
    }
    outs(&g, &mut out);
    guarded_outs(model, &mut out)?;
    guarded_cancels(model, &mut out)?;
    cancellable(model, &mut out);
    crate::backlog::host(&g, &mut out)?;
    guarded_events(model, &mut out)?;
    release(model, &mut out)?;
    Ok(out)
}

fn types(g: &Gen<'_>, out: &mut String) {
    let _ = writeln!(
        out,
        "/// A failed call: its status code and the reason.\n#[derive(Clone, Debug, ComponentType, Lift, Lower)]\n#[component(record)]\npub struct Error {{\n    #[component(name = \"code\")]\n    pub code: i32,\n    #[component(name = \"message\")]\n    pub message: String,\n}}\n"
    );
    for r in g.model.records.values() {
        let _ = writeln!(
            out,
            "#[derive(Clone, Debug, ComponentType, Lift, Lower)]\n#[component(record)]\npub struct {} {{",
            g.record_path(&r.name)
        );
        for f in r.fields.iter().filter(|f| !f.is_size()) {
            let _ = writeln!(
                out,
                "    #[component(name = \"{}\")]\n    pub {}: {},",
                kebab(&f.name),
                field(&f.name),
                g.wit_ty(&f.ty)
            );
        }
        let _ = writeln!(out, "}}\n");
    }
}

fn tables(model: &Model, out: &mut String) {
    let _ = writeln!(
        out,
        "/// The native tables of every interface guests reach (none: the host lacks it).\n#[derive(Clone, Copy, Default)]\npub struct Tables {{"
    );
    for i in model.interfaces.iter().filter(|i| !i.excluded()) {
        let _ = writeln!(
            out,
            "    pub {}: Option<&'static soulshale_abi::{}::{}>,",
            raw_ident(i.area),
            i.area,
            i.table
        );
    }
    let _ = writeln!(
        out,
        "}}\n\nimpl Tables {{\n    /// Fetches the tables from the root.\n    ///\n    /// # Safety\n    /// `root` is the host's root table.\n    pub unsafe fn fetch(root: &soulshale_abi::HostRoot, plugin: soulshale_abi::PluginId) -> Tables {{\n        Tables {{"
    );
    for i in model.interfaces.iter().filter(|i| !i.excluded()) {
        let _ = writeln!(
            out,
            "            {}: unsafe {{ rt::interface(root, plugin, \"{}\", {}) }},",
            raw_ident(i.area),
            i.name,
            i.minor
        );
    }
    let _ = writeln!(
        out,
        "        }}\n    }}\n\n    /// The interfaces (and minors) the host lacks.\n    pub fn lacking(&self) -> Vec<(&'static str, u16)> {{\n        let mut v = Vec::new();"
    );
    for i in model.interfaces.iter().filter(|i| !i.excluded()) {
        let _ = writeln!(
            out,
            "        if self.{}.is_none() {{ v.push((\"{}\", {})); }}",
            raw_ident(i.area),
            i.name,
            i.minor
        );
    }
    let _ = writeln!(out, "        v\n    }}\n}}\n");
}

/// The Rust result type of a callback export.
fn callback_ret(g: &Gen<'_>, c: &Callback) -> String {
    let outs = wit::cb_results(&c.params);
    let value = match outs.as_slice() {
        [] => "()".to_owned(),
        [one] => g.wit_ty(one),
        many => format!(
            "({})",
            many.iter()
                .map(|t| g.wit_ty(t))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    match c.ret {
        CbRet::Status => format!("(Result<{value}, i32>,)"),
        CbRet::Bool => "(bool,)".to_owned(),
        CbRet::Unit if outs.is_empty() => "()".to_owned(),
        CbRet::Unit => format!("({value},)"),
    }
}

/// The Rust parameter types of a callback export.
fn callback_params(g: &Gen<'_>, c: &Callback) -> String {
    let mut types = vec!["u32".to_owned(), "u64".to_owned()];
    for p in c
        .params
        .iter()
        .filter(|p| !matches!(p.kind, CbKind::Ctx | CbKind::Sink))
    {
        types.push(g.wit_ty(&p.ty));
    }
    format!("({},)", types.join(", "))
}

fn is_event(c: &Callback) -> bool {
    c.params.iter().any(|p| p.kind == CbKind::Event)
}

fn exports(g: &Gen<'_>, out: &mut String) {
    let _ = writeln!(
        out,
        "/// The functions a guest exports for callbacks (none: an older guest lacks it).\n#[derive(Clone)]\npub struct Exports {{\n    pub last_error: Option<TypedFunc<(), (String,)>>,\n    pub packed_inline: Option<TypedFunc<rt::InlineParams, (i32,)>>,"
    );
    for c in g.model.callbacks.values().filter(|c| !is_event(c)) {
        let _ = writeln!(
            out,
            "    pub {}: Option<TypedFunc<{}, {}>>,",
            rust_snake(&wit::callback_name(c)),
            callback_params(g, c),
            callback_ret(g, c)
        );
    }
    for r in &g.model.event_records {
        let w = g.record_path(r);
        let ty = if crate::packed::is_packed(g.model, r) {
            // Typed per call (its block is borrowed): checked when looked up.
            "wasmtime::component::Func".to_owned()
        } else {
            format!("TypedFunc<(u32, u64, {w}), (i32,)>")
        };
        let _ = writeln!(
            out,
            "    pub {}: Option<{ty}>,",
            rust_snake(&wit::event_export(r))
        );
    }
    let _ = writeln!(
        out,
        "}}\n\nimpl Exports {{\n    /// Looks the exports up.\n    pub fn new(store: &mut Store<State>, instance: &Instance) -> Exports {{\n        let iface = instance.get_export_index(&mut *store, None, \"soulshale:guest/callbacks\");\n        Exports {{\n            last_error: rt::typed(store, instance, iface.as_ref(), \"last-error\"),\n            packed_inline: rt::typed(store, instance, iface.as_ref(), \"on-packed-inline\"),"
    );
    for c in g.model.callbacks.values().filter(|c| !is_event(c)) {
        let _ = writeln!(
            out,
            "            {}: rt::typed(store, instance, iface.as_ref(), \"{}\"),",
            rust_snake(&wit::callback_name(c)),
            wit::callback_name(c)
        );
    }
    for r in &g.model.event_records {
        let lookup = if crate::packed::is_packed(g.model, r) {
            "rt::packed_export"
        } else {
            "rt::typed"
        };
        let _ = writeln!(
            out,
            "            {}: {lookup}(store, instance, iface.as_ref(), \"{}\"),",
            rust_snake(&wit::event_export(r)),
            wit::event_export(r)
        );
    }
    let _ = writeln!(out, "        }}\n    }}\n}}\n");
}

/// The native parameter type of a callback parameter.
fn cb_native(g: &Gen<'_>, p: &CbParam) -> String {
    match p.kind {
        CbKind::Ctx => "soulshale_abi::Ctx".to_owned(),
        CbKind::Value | CbKind::Out => g.native_ty(&p.ty),
        CbKind::In => format!("*const {}", g.native_ty(&p.ty)),
        CbKind::InOut => format!("*mut {}", g.native_ty(&p.ty)),
        CbKind::Event => "*mut soulshale_abi::EventHeader".to_owned(),
        CbKind::Sink => format!("*const soulshale_abi::ListSink<{}>", g.native_ty(&p.ty)),
    }
}

fn cb_ret_native(ret: CbRet) -> &'static str {
    match ret {
        CbRet::Status => " -> soulshale_abi::Status",
        CbRet::Bool => " -> soulshale_abi::Bool",
        CbRet::Unit => "",
    }
}

fn cb_ret_rust(ret: CbRet) -> &'static str {
    match ret {
        CbRet::Status | CbRet::Unit => "()",
        CbRet::Bool => "bool",
    }
}

/// One function per callback type that converts the arguments, calls the guest's export and
/// applies its results.
fn callbacks(g: &Gen<'_>, out: &mut String) -> Result<(), String> {
    let _ = writeln!(
        out,
        "/// Calls into the guest per callback type.\npub mod call {{\n    use super::*;\n"
    );
    for c in g.model.callbacks.values() {
        let name = rust_snake(&kebab(&c.name));
        let params: Vec<String> = c
            .params
            .iter()
            .filter(|p| p.kind != CbKind::Ctx)
            .map(|p| format!("p_{}: {}", p.name, cb_native(g, p)))
            .collect();
        let _ = writeln!(
            out,
            "    /// `{}`.\n    #[allow(unused_variables, clippy::too_many_arguments)]\n    pub fn {name}(e: &mut Entry<'_>, index: u32, user: u64{}) -> Result<{}, Fail> {{",
            c.name,
            params.iter().map(|p| format!(", {p}")).collect::<String>(),
            cb_ret_rust(c.ret)
        );
        if let Some(p) = c.params.iter().find(|p| p.kind == CbKind::Event) {
            let _ = writeln!(
                out,
                "        super::dispatch_event(e, index, user, p_{})\n    }}\n",
                p.name
            );
            continue;
        }
        if c.name == PACKET {
            let _ = writeln!(
                out,
                "        if !guard::packet_delivered(e.state(), p_event.cast_const()) {{ return Ok(()); }}"
            );
        }
        let args: Vec<&CbParam> = c
            .params
            .iter()
            .filter(|p| !matches!(p.kind, CbKind::Ctx | CbKind::Sink))
            .collect();
        let _ = writeln!(
            out,
            "        let args = {{\n            let cx = &mut e.cx_borrowed();"
        );
        let mut names = vec!["index".to_owned(), "user".to_owned()];
        for p in &args {
            let value = match p.kind {
                CbKind::In if p.may_lack() => format!(
                    "{{ let v = unsafe {{ cx.player(p_{}) }}?; {} }}",
                    p.name,
                    g.from_native(&p.ty, "v")
                ),
                CbKind::In | CbKind::InOut => format!(
                    "{{ let v = unsafe {{ rt::deref(p_{}) }}?; {} }}",
                    p.name,
                    g.from_native(&p.ty, "v")
                ),
                _ => g.from_native(&p.ty, &format!("&p_{}", p.name)),
            };
            let _ = writeln!(out, "            let a_{} = {value};", p.name);
            names.push(format!("a_{}", p.name));
        }
        let _ = writeln!(out, "            ({},)\n        }};", names.join(", "));
        let export = rust_snake(&wit::callback_name(c));
        let _ = writeln!(
            out,
            "        let f = e.exports().{export}.clone().ok_or_else(|| Fail::missing(\"{}\"))?;",
            wit::callback_name(c)
        );
        let _ = match crate::later::host_params(g.model, &c.name) {
            Some(records) => writeln!(
                out,
                "        e.set_params({records});\n        let r = e.call(&f, args);\n        e.set_params([rt::NO_RECORD; 2]);\n        let r = r?;"
            ),
            None if c.name == PACKET => writeln!(
                out,
                "        e.set_packet(crate::state::Raw(p_event.cast_const().cast()));\n        let r = e.call(&f, args);\n        e.set_packet(crate::state::Raw(core::ptr::null()));\n        let r = r?;"
            ),
            None => writeln!(out, "        let r = e.call(&f, args)?;"),
        };
        // The results in order: `InOut` values and sinks, the slots of read records.
        let results: Vec<(&CbParam, Option<&str>)> = c
            .params
            .iter()
            .flat_map(|p| match p.kind {
                CbKind::InOut | CbKind::Sink => vec![(p, None)],
                _ => p.slots.iter().map(|(s, _)| (p, Some(s.as_str()))).collect(),
            })
            .collect();
        let value = match c.ret {
            // Its text went to the caller.
            CbRet::Status if c.name == FUNCTION => {
                "let v = match r.0 { Ok(v) => v, Err(code) => return Err(Fail::new(code, \"\")) };"
            }
            CbRet::Status => {
                let regular = c.regular();
                if !regular.is_empty() {
                    let _ = writeln!(
                        out,
                        "        if let Err(code @ ({})) = r.0 {{ return Err(e.declined(code)); }}",
                        regular.join(" | ")
                    );
                }
                "let v = match r.0 { Ok(v) => v, Err(code) => return Err(e.failed(code)) };"
            }
            CbRet::Bool => "return Ok(r.0);",
            CbRet::Unit if results.is_empty() => "let _ = r; return Ok(());",
            CbRet::Unit => "let v = r.0;",
        };
        let _ = writeln!(out, "        {value}");
        if !matches!(c.ret, CbRet::Bool) && !(c.ret == CbRet::Unit && results.is_empty()) {
            let parts: Vec<String> = if results.len() == 1 {
                vec!["v".to_owned()]
            } else {
                (0..results.len()).map(|i| format!("v.{i}")).collect()
            };
            let _ = writeln!(out, "        let cx = &mut e.cx_borrowed();");
            for ((p, slot), v) in results.iter().zip(&parts) {
                if let Some(s) = slot {
                    let _ = writeln!(
                        out,
                        "        unsafe {{ rt::set_slot(rt::deref(p_{}).map(|r| r.{})?, {v}) }};",
                        p.name,
                        raw_ident(s)
                    );
                    continue;
                }
                match p.kind {
                    CbKind::InOut if matches!(p.ty, Ty::Record(_)) => {
                        let _ = writeln!(
                            out,
                            "        Convert::write_back(&{v}, unsafe {{ rt::deref_mut(p_{}) }}?, cx)?;",
                            p.name
                        );
                    }
                    CbKind::InOut => {
                        let _ = writeln!(
                            out,
                            "        *unsafe {{ rt::deref_mut(p_{}) }}? = {};",
                            p.name,
                            g.to_native(&p.ty, &format!("&{v}"))
                        );
                    }
                    CbKind::Sink => {
                        let _ = writeln!(
                            out,
                            "        unsafe {{ rt::push_list(p_{}, &{v}, |v, cx: &mut Cx<'_>| Ok({}), cx) }}?;",
                            p.name,
                            g.to_native(&p.ty, "v")
                        );
                    }
                    _ => {}
                }
            }
            let _ = writeln!(out, "        Ok(())");
        }
        let _ = writeln!(out, "    }}\n");
    }
    let _ = writeln!(out, "}}\n");
    Ok(())
}

/// The trampolines the native host calls for the callbacks of registration records.
fn trampolines(g: &Gen<'_>, out: &mut String) -> Result<(), String> {
    for r in g.model.records.values().filter(|r| r.has_callbacks()) {
        let module = format!("cb_{}", rust_snake(&kebab(&r.name)));
        let _ = writeln!(
            out,
            "/// The trampolines of `{}`.\nmod {module} {{\n    use super::*;\n",
            r.name
        );
        let fns: Vec<&crate::model::Field> = r
            .fields
            .iter()
            .filter(|f| matches!(f.ty, Ty::Callback { .. }))
            .collect();
        for (i, f) in fns.iter().enumerate() {
            let Ty::Callback { name, .. } = &f.ty else {
                continue;
            };
            if name == "DropFn" {
                continue;
            }
            let c = g
                .model
                .callbacks
                .get(name)
                .ok_or_else(|| format!("{}.{}: unknown callback {name}", r.name, f.name))?;
            let task = r.name == "TaskSpec" && f.name == "run";
            trampoline(g, out, (&raw_ident(&f.name), task), i, c);
        }
        let _ = writeln!(out, "}}\n");
    }
    Ok(())
}

/// The trampolines of the callbacks guests pass to out functions (`ChatRendererOut::set`),
/// one module per out record, named `<function>_<parameter>`.
fn out_trampolines(g: &Gen<'_>, out: &mut String) -> Result<(), String> {
    for o in g.model.outs.values() {
        let fns: Vec<(&OutFn, Vec<(&CbParam, &str)>)> = o
            .fns
            .iter()
            .map(|f| {
                let cbs = f
                    .params
                    .iter()
                    .filter_map(|p| match &p.ty {
                        Ty::Callback { name, .. } => Some((p, name.as_str())),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                (f, cbs)
            })
            .filter(|(_, cbs)| !cbs.is_empty())
            .collect();
        if fns.is_empty() {
            continue;
        }
        let _ = writeln!(
            out,
            "/// The trampolines of the callbacks passed to `{}`.\nmod cb_out_{} {{\n    use super::*;\n",
            o.name,
            rust_snake(&kebab(&o.name))
        );
        for (f, cbs) in fns {
            for (i, (p, name)) in cbs.iter().enumerate() {
                let c = g.model.callbacks.get(*name).ok_or_else(|| {
                    format!(
                        "{}.{}({}): unknown callback {name}",
                        o.name, f.field, p.name
                    )
                })?;
                trampoline(g, out, (&format!("{}_{}", f.field, p.name), false), i, c);
            }
        }
        let _ = writeln!(out, "}}\n");
    }
    Ok(())
}

/// A trampoline the native host calls for the guest function `i` of a callback's data; `task`: it
/// runs a scheduled task.
fn trampoline(
    g: &Gen<'_>,
    out: &mut String,
    (fn_name, task): (&str, bool),
    i: usize,
    c: &Callback,
) {
    let params: Vec<String> = c
        .params
        .iter()
        .map(|p| format!(", p_{}: {}", p.name, cb_native(g, p)))
        .collect();
    let ctx = c
        .params
        .iter()
        .find(|p| p.kind == CbKind::Ctx)
        .map_or("core::ptr::null_mut()".to_owned(), |p| {
            format!("p_{}", p.name)
        });
    let args: String = c
        .params
        .iter()
        .filter(|p| p.kind != CbKind::Ctx)
        .map(|p| format!(", p_{}", p.name))
        .collect();
    let event = c.params.iter().find(|p| p.kind == CbKind::Event);
    let late = match event {
        Some(e) => format!("p_{}", e.name),
        // What a player or the console runs comes after what waits for the guest.
        None if c.name == "CommandFn" => "Late::Fails, Order::Keeps".to_owned(),
        None if MAY_FAIL.contains(&c.name.as_str()) => "Late::Fails, Order::Any".to_owned(),
        None => "Late::Waits, Order::Any".to_owned(),
    };
    let call = format!(
        "rt::callback(user, {i}, ({ctx}, {late}), |e, index, user| call::{}(e, index, user{args}))",
        rust_snake(&kebab(&c.name))
    );
    let body = match c.ret {
        // Its caller learns whether it ran.
        _ if task => format!(
            "rt::status({})",
            call.replacen("rt::callback(user, 0, ", "rt::task(user, ", 1)
                .replacen(
                    &format!("({ctx}, {late})"),
                    &format!("{ctx}, (run, retired)"),
                    1
                )
        ),
        _ if c.name == FUNCTION => call
            .replacen("rt::callback(", "function::called(", 1)
            .replacen(
                &format!(", ({ctx}, {late}), "),
                &format!(", {ctx}, (p_call, p_answer), "),
                1,
            ),
        CbRet::Status if let Some(e) = event => {
            let call = call.replacen("rt::callback(user, 0, ", "rt::heard(user, ", 1);
            format!("rt::status(guard::handled(user, p_{}, {call}))", e.name)
        }
        CbRet::Status if let Some((_, record)) = ENDS.iter().find(|(name, _)| *name == c.name) => {
            format!(
                "rt::status(rt::ended(user, {ctx}, || keep_{}(p_done), |e, index, user| call::{}(e, index, user{args})))",
                rust_snake(&kebab(record)),
                rust_snake(&kebab(&c.name))
            )
        }
        CbRet::Status if c.name == "CommandFn" => {
            format!("command::ran(user, p_invocation, {call})")
        }
        CbRet::Status if TOLD.contains(&c.name.as_str()) => format!("rt::status({call})"),
        CbRet::Status if c.name == "PlaceholderFn" => {
            format!("rt::answered(soulshale_abi::status::NOT_FOUND, {call})")
        }
        // The host takes only this one for "nothing changed": a payment after any other may be made.
        CbRet::Status if c.name.starts_with("Economy") => {
            format!("rt::answered(soulshale_abi::interop::interop_status::BUSY, {call})")
        }
        CbRet::Status => format!("rt::answered(soulshale_abi::status::ERROR, {call})"),
        CbRet::Bool => format!("u32::from({call}.unwrap_or(false))"),
        CbRet::Unit => format!("let _ = {call};"),
    };
    let _ = writeln!(
        out,
        "    pub unsafe extern \"C\" fn {fn_name}(user: *mut core::ffi::c_void{}){} {{\n        {body}\n    }}\n",
        params.concat(),
        cb_ret_native(c.ret)
    );
}

/// `event-changes`: a handler's changed record, written back into the running event. A call
/// outside that event's handler traps the guest.
fn event_changes(g: &Gen<'_>, out: &mut String) {
    let _ = writeln!(
        out,
        "fn link_event_changes(linker: &mut Linker<State>) -> wasmtime::Result<()> {{\n    let mut inst = linker.instance(\"soulshale:guest/event-changes\")?;"
    );
    for (record, r) in g.model.event_records.iter().enumerate() {
        let _ = writeln!(
            out,
            "    inst.func_wrap(\"{}\", |mut store: StoreContextMut<'_, State>, (w,): ({},)| -> wasmtime::Result<()> {{\n        rt::host_call(&mut store, |cx| rt::changed(cx, {record}, &w)).map_err(|e| wasmtime::Error::msg(e.message))\n    }})?;",
            wit::event_changed(r),
            g.record_path(r)
        );
    }
    let _ = writeln!(out, "    Ok(())\n}}\n");
}

/// The dispatch of an event to the export of its record.
fn events(g: &Gen<'_>, out: &mut String) {
    let _ = writeln!(
        out,
        "/// Calls the guest's handler of the event's record.\nfn dispatch_event(e: &mut Entry<'_>, index: u32, user: u64, event: *mut soulshale_abi::EventHeader) -> Result<(), Fail> {{\n    let kind = unsafe {{ rt::deref(event) }}?.kind;\n    if !guard::delivered(e.state(), kind, event) {{ return Ok(()); }}\n    let mut lines = guard::open_lines(e.state(), kind, event);\n    let event = match &mut lines {{\n        guard::OpenLines::All => event,\n        guard::OpenLines::Some(lines) => lines.event(),\n        guard::OpenLines::Nothing => return Ok(()),\n    }};\n    match kind {{"
    );
    for (record, r) in g.model.event_records.iter().enumerate() {
        let kinds: Vec<String> = g
            .model
            .events
            .iter()
            .filter(|k| &k.record == r && k.excluded.is_none())
            .map(|k| k.kind.to_string())
            .collect();
        let export = rust_snake(&wit::event_export(r));
        let pattern = if r == "CustomEvent" {
            "k if k >= soulshale_abi::events::event::FIRST_CUSTOM".to_owned()
        } else if kinds.is_empty() {
            continue;
        } else {
            kinds.join(" | ")
        };
        let call = if crate::packed::is_packed(g.model, r) {
            "event_packed"
        } else {
            "event"
        };
        let _ = writeln!(
            out,
            "        {pattern} => rt::{call}::<{}>(e, index, user, event, {record}, |x| x.{export}),",
            g.record_path(r)
        );
    }
    let _ = writeln!(
        out,
        "        _ => Err(Fail::unsupported(\"an event kind guests do not receive\")),\n    }}\n}}\n"
    );
    let excluded: Vec<String> = g
        .model
        .events
        .iter()
        .filter(|k| k.excluded.is_some())
        .map(|k| k.kind.to_string())
        .collect();
    let _ = writeln!(
        out,
        "/// Event kinds guests cannot subscribe to.\npub const EXCLUDED_EVENTS: &[u32] = &[{}];\n",
        excluded.join(", ")
    );
    let named = g.model.events.iter().filter(|k| k.excluded.is_none());
    let names: Vec<String> = named
        .map(|k| format!("(\"{}\", {})", k.name, k.kind))
        .collect();
    let _ = writeln!(
        out,
        "/// The event kinds guests can subscribe to, by name.\npub const EVENT_NAMES: &[(&str, u32)] = &[{}];\n",
        names.join(", ")
    );
}

/// The actions of the event kinds that share the record `ActionEvent` with `GAMEPLAY_ACTION`:
/// they never come as that kind.
const OWN_KIND_ACTIONS: &[(&str, &[&str])] = &[
    ("ENTITY_AIR_CHANGE", &["AIR_CHANGE"]),
    (
        "ENTITY_WORLD_CHANGE",
        &["ADD_TO_WORLD", "REMOVE_FROM_WORLD"],
    ),
    ("CLIENT_TICK_END", &["CLIENT_TICK_END"]),
    ("ENTITY_MOVE", &["ENTITY_MOVE"]),
    (
        "PLAYER_CHUNK_SEND",
        &["PLAYER_CHUNK_LOAD", "PLAYER_CHUNK_UNLOAD"],
    ),
    ("ENTITY_COLLIDE", &["ENTITY_COLLIDE"]),
    ("ENTITY_EFFECT_TICK", &["EFFECT_TICK"]),
    ("ENTITY_JUMP", &["ENTITY_JUMP"]),
    ("ENTITY_PATHFIND", &["ENTITY_PATHFIND"]),
    ("ENDERMAN_ATTACK_PLAYER", &["ENDERMAN_ATTACK_PLAYER"]),
    ("ENTITY_INSIDE_BLOCK", &["INSIDE_BLOCK"]),
    (
        "SLIME_PATHFIND",
        &[
            "SLIME_SWIM",
            "SLIME_TARGET",
            "SLIME_WANDER",
            "SLIME_CHANGE_DIRECTION",
        ],
    ),
    ("PLAYER_NATURAL_SPAWN", &["PLAYER_NATURAL_SPAWN"]),
];

/// `ACTION_NAMES` and `OWN_KIND_ACTIONS`: the actions of `GAMEPLAY_ACTION`, and those that come
/// as another kind.
fn actions(model: &Model, out: &mut String) -> Result<(), String> {
    const KIND: &str = "GAMEPLAY_ACTION";
    let shares = |k: &&crate::model::EventKind| k.record == "ActionEvent" && k.name != KIND;
    for k in model.events.iter().filter(shares) {
        if !OWN_KIND_ACTIONS.iter().any(|(name, _)| *name == k.name) {
            return Err(format!(
                "OWN_KIND_ACTIONS: name the actions that come as {} and not as {KIND}",
                k.name
            ));
        }
    }
    let constants = crate::sdk::constants(model)?;
    let mut all: Vec<(String, i64)> = constants
        .into_iter()
        .filter(|(group, ..)| group == "gameplay_action")
        .map(|(_, name, _, value)| (name, value))
        .collect();
    let mut own = Vec::new();
    for (kind, names) in OWN_KIND_ACTIONS {
        for name in *names {
            let place = all.iter().position(|(n, _)| n == name);
            let place = place.ok_or_else(|| format!("OWN_KIND_ACTIONS: no action {name}"))?;
            all.remove(place);
            own.push(format!("(\"{name}\", \"{kind}\")"));
        }
    }
    let names: Vec<String> = all
        .iter()
        .map(|(name, value)| format!("(\"{name}\", {value})"))
        .collect();
    let _ = writeln!(
        out,
        "/// The actions that come as `{KIND}`, by name.\npub const ACTION_NAMES: &[(&str, u32)] = &[{}];\n\n/// The other actions, each with the event kind it comes as.\npub const OWN_KIND_ACTIONS: &[(&str, &str)] = &[{}];\n",
        names.join(", "),
        own.join(", ")
    );
    Ok(())
}

/// The WIT parameter types of a function (as the linker closure receives them).
fn param_ty(g: &Gen<'_>, p: &Param) -> String {
    match p.kind {
        ParamKind::Value | ParamKind::InOut => g.wit_ty(&p.ty),
        ParamKind::Opt => format!("Option<{}>", g.wit_ty(&p.ty)),
        ParamKind::Fill => "u32".to_owned(),
        ParamKind::Ctx => "bool".to_owned(),
    }
}

/// The Rust type of a function's result (`Result<…, Error>`).
fn result_ty(g: &Gen<'_>, f: &Function, later: Option<&LaterList<'_>>) -> String {
    if let Some(l) = later {
        let record = rust_camel(&l.wit_record(g.model));
        return format!("Result<Vec<{record}>, Error>");
    }
    let types = wit::results(f);
    let value = match types.as_slice() {
        [] => "()".to_owned(),
        [one] => g.wit_ty(one),
        many => format!(
            "({})",
            many.iter()
                .map(|t| g.wit_ty(t))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    format!("Result<{value}, Error>")
}

fn interface(g: &Gen<'_>, out: &mut String, i: &Interface) -> Result<(), String> {
    let area = rust_snake(i.area);
    let _ = writeln!(
        out,
        "#[allow(unused_variables, unused_mut, clippy::needless_question_mark, clippy::let_unit_value)]\nfn link_{area}(linker: &mut Linker<State>, tables: &Tables, allow: &dyn Fn(&str, &str) -> bool) -> wasmtime::Result<()> {{\n    let Some(t) = tables.{} else {{ return Ok(()); }};\n    let mut inst = linker.instance(\"{}/api@{}\")?;",
        raw_ident(i.area),
        wit::package(i.area),
        wit::version(i.minor)
    );
    for f in i.functions.iter().filter(|f| f.excluded.is_none()) {
        function(g, out, i, f, None, None)?;
        for l in crate::later::of_result(g.model, f) {
            function(g, out, i, f, Some(&l), None)?;
        }
        for l in crate::later::of_input(g.model, f) {
            function(g, out, i, f, None, Some(&l))?;
        }
    }
    let _ = writeln!(out, "    Ok(())\n}}\n");
    Ok(())
}

/// The linker function of `f`, or of the list `later` that has more of its records' fields, or
/// of `input` that takes more of them.
fn function(
    g: &Gen<'_>,
    out: &mut String,
    i: &Interface,
    f: &Function,
    later: Option<&LaterList<'_>>,
    input: Option<&LaterInput<'_>>,
) -> Result<(), String> {
    let mut names: Vec<String> = f.params.iter().map(|p| format!("w_{}", p.name)).collect();
    let mut types: Vec<String> = f.params.iter().map(|p| param_ty(g, p)).collect();
    for (l, field) in input
        .iter()
        .flat_map(|l| l.fields.iter().map(move |f| (l, f)))
    {
        names.push(format!("w_{}", l.arg(field)));
        types.push(g.wit_ty(&field.ty));
    }
    let pattern = format!(
        "({}{})",
        names.join(", "),
        if names.len() == 1 { "," } else { "" }
    );
    let tuple = format!(
        "({}{})",
        types.join(", "),
        if types.len() == 1 { "," } else { "" }
    );
    let result = result_ty(g, f, later);
    let name = later.map(|l| &l.name).or(input.map(|l| &l.name));
    let wit_name = name.map_or_else(|| kebab(&f.name), Clone::clone);
    let _ = writeln!(
        out,
        "    if allow(\"{}\", \"{}\") {{\n        inst.func_wrap(\"{wit_name}\", move |mut store: StoreContextMut<'_, State>, {pattern}: {tuple}| -> wasmtime::Result<({result},)> {{\n            Ok((rt::host_call(&mut store, |cx| {{",
        i.name, f.name
    );
    if let Some((_, _, body)) = OVERRIDES
        .iter()
        .find(|(n, name, _)| *n == i.name && *name == f.name)
    {
        let _ = writeln!(out, "                {body}");
    } else {
        for c in GUARDED
            .iter()
            .filter(|c| c.interface == i.name && c.function == f.name)
        {
            let params: Vec<String> = c.params.iter().map(|p| format!("&w_{p}")).collect();
            let _ = writeln!(
                out,
                "                if guard::{}(cx, {}) {{ guard::require(cx.state, \"{}\", \"{}.{} with {}\")?; }}",
                c.guard,
                params.join(", "),
                c.capability,
                i.name,
                f.name,
                c.what
            );
        }
        call(g, out, i, f, later, input)?;
    }
    let _ = writeln!(
        out,
        "            }}),))\n        }})?;\n    }} else {{\n        inst.func_wrap(\"{wit_name}\", move |store: StoreContextMut<'_, State>, _args: {tuple}| -> wasmtime::Result<({result},)> {{\n            Ok((Err(guard::denied(store.data(), \"{}\", \"{}\")),))\n        }})?;\n    }}",
        i.name, f.name
    );
    Ok(())
}

/// The body of a linker function: convert, call, convert back.
fn call(
    g: &Gen<'_>,
    out: &mut String,
    i: &Interface,
    f: &Function,
    later: Option<&LaterList<'_>>,
    input: Option<&LaterInput<'_>>,
) -> Result<(), String> {
    let counted = COUNTED
        .iter()
        .find(|(n, name, ..)| *n == i.name && *name == f.name);
    let fills = f.params.iter().filter(|p| p.kind == ParamKind::Fill);
    let gives = f.result.iter().chain(fills.map(|p| &p.ty));
    let before = match counted {
        Some((_, _, before, _)) => before,
        None if gives.into_iter().any(|t| t.has_handle(g.model)) => ROOM,
        None => "",
    };
    let _ = writeln!(out, "                {before}");
    if let Some((.., code)) = STORED
        .iter()
        .find(|(n, name, _)| *n == i.name && *name == f.name)
    {
        let holder = if i.name == "soulshale.blocks" {
            "(Convert::to_native(&w_world, cx)?, Convert::to_native(&w_pos, cx)?)"
        } else {
            "Convert::to_native(&w_entity, cx)?"
        };
        let _ = writeln!(
            out,
            "                let holder = {holder};\n                {code}"
        );
    }
    let first = if f.takes_ctx {
        "cx.ctx()?"
    } else {
        "cx.plugin()"
    };
    let _ = writeln!(out, "                let first = {first};");
    let mut args = vec!["first".to_owned()];
    for p in &f.params {
        let w = format!("w_{}", p.name);
        let a = format!("a_{}", p.name);
        match p.kind {
            ParamKind::Value => {
                let more = input.filter(|l| l.param.name == p.name);
                let _ = writeln!(
                    out,
                    "                let {}{a} = {};",
                    if more.is_some() { "mut " } else { "" },
                    g.to_native(&p.ty, &format!("&{w}"))
                );
                for (l, field) in more
                    .iter()
                    .flat_map(|l| l.fields.iter().map(move |f| (l, f)))
                {
                    let _ = writeln!(
                        out,
                        "                {a}.{} = {};",
                        raw_ident(&field.name),
                        g.to_native(&field.ty, &format!("&w_{}", l.arg(field)))
                    );
                }
                args.push(if p.pointer { format!("&{a}") } else { a });
            }
            ParamKind::Opt => {
                let _ = writeln!(
                    out,
                    "                let {a} = match &{w} {{ Some(v) => Some({}), None => None }};",
                    g.to_native(&p.ty, "v")
                );
                args.push(format!(
                    "{a}.as_ref().map_or(core::ptr::null(), |v| v as *const _)"
                ));
            }
            ParamKind::InOut => {
                let _ = writeln!(
                    out,
                    "                let mut {a} = {};",
                    g.to_native(&p.ty, &format!("&{w}"))
                );
                args.push(format!("&mut {a}"));
            }
            ParamKind::Fill => {
                if !p.ty.zero_valid(g.model) {
                    return Err(format!("{}: a filled list of {:?}", f.name, p.ty));
                }
                let _ = writeln!(
                    out,
                    "                let mut {a}: Vec<{}> = rt::zeroed_vec(&*cx, {w})?;",
                    g.native_ty(&p.ty)
                );
                args.push(format!(
                    "soulshale_abi::ItemsMut {{ ptr: {a}.as_mut_ptr(), len: {a}.len() }}"
                ));
            }
            ParamKind::Ctx => {
                let _ = writeln!(
                    out,
                    "                let {a} = if {w} {{ cx.ctx()? }} else {{ core::ptr::null_mut() }};"
                );
                args.push(a);
            }
        }
    }
    if f.registers {
        let _ = writeln!(
            out,
            "                if let Some(r) = cx.replayed() {{ return r; }}\n                let r = (|| -> Result<_, Fail> {{"
        );
    }
    let args = args.join(", ");
    let name = raw_ident(&f.name);
    let result = match &f.result {
        None => {
            let _ = writeln!(
                out,
                "                cx.status(unsafe {{ (t.{name})({args}) }})?;"
            );
            None
        }
        Some(Ty::Str) => {
            let _ = writeln!(
                out,
                "                let r = cx.call_str(|o| unsafe {{ (t.{name})({args}, o) }})?;"
            );
            Some("r".to_owned())
        }
        Some(Ty::Bytes) => {
            let _ = writeln!(
                out,
                "                let r = cx.call_bytes(|o| unsafe {{ (t.{name})({args}, o) }})?;"
            );
            Some("r".to_owned())
        }
        Some(Ty::List(inner)) => {
            let _ = writeln!(
                out,
                "                let r = cx.call_list(|o| unsafe {{ (t.{name})({args}, o) }}, |v: &{}, cx: &mut Cx<'_>| Ok({}))?;",
                g.native_ty(inner),
                later.map_or_else(
                    || g.from_native(inner, "v"),
                    |l| crate::later::host_element(g, l)
                )
            );
            Some("r".to_owned())
        }
        Some(t) => {
            let _ = writeln!(
                out,
                "                let mut o = core::mem::MaybeUninit::<{}>::uninit();\n                cx.status(unsafe {{ (t.{name})({args}, o.as_mut_ptr()) }})?;\n                let o = unsafe {{ o.assume_init() }};\n                let r = {};",
                g.native_ty(t),
                g.from_native(t, "&o")
            );
            Some("r".to_owned())
        }
    };
    for p in f.params.iter().filter(|p| p.consumes) {
        if let Ty::Handle(k) = &p.ty {
            let _ = writeln!(
                out,
                "                cx.consumed({}, w_{});",
                g.handle_index(k),
                p.name
            );
        }
    }
    if let Some((.., after)) = counted {
        let _ = writeln!(out, "                {after}");
    }
    let mut values = Vec::new();
    for p in f.params.iter().filter(|p| p.kind == ParamKind::InOut) {
        values.push(g.from_native(&p.ty, &format!("&a_{}", p.name)));
    }
    for p in f.params.iter().filter(|p| p.kind == ParamKind::Fill) {
        values.push(format!(
            "a_{}.iter().map(|v| Ok({})).collect::<Result<Vec<_>, Fail>>()?",
            p.name,
            g.from_native(&p.ty, "v")
        ));
    }
    values.extend(result);
    let value = match values.len() {
        0 => "()".to_owned(),
        1 => values.remove(0),
        _ => format!("({})", values.join(", ")),
    };
    if f.registers {
        let _ = writeln!(
            out,
            "                Ok({value})\n                }})();\n                cx.record(&r);\n                r"
        );
    } else {
        let _ = writeln!(out, "                Ok({value})");
    }
    Ok(())
}

/// The imports of the out records (`text-out-set`, …) in `soulshale:core/host`.
fn outs(g: &Gen<'_>, out: &mut String) {
    let _ = writeln!(
        out,
        "#[allow(unused_variables, unused_mut, clippy::let_unit_value)]\nfn link_outs(linker: &mut Linker<State>) -> wasmtime::Result<()> {{\n    let mut inst = linker.instance(\"soulshale:core/host@{}\")?;\n    rt::link_host(&mut inst)?;",
        wit::version(g.model.core_minor)
    );
    for (index, o) in g.model.outs.values().enumerate() {
        for f in &o.fns {
            out_fn(g, out, index, o, f);
        }
    }
    let _ = writeln!(out, "    Ok(())\n}}\n");
}

/// `GUARDED_OUTS`: the out fields of events that need a capability, by event kind.
fn guarded_outs(model: &Model, out: &mut String) -> Result<(), String> {
    let _ = writeln!(
        out,
        "/// The out fields of events that need a capability: the event kind, the field's out\n/// record, which texts need it (all without a function), the capability and what it does.\npub const GUARDED_OUTS: &[(u32, guard::OutField, Option<fn(&str) -> bool>, &str, &str)] = &["
    );
    for (record, field, kinds, when, capability) in GUARDED_OUTS {
        let when = when.map_or("None".to_owned(), |f| format!("Some(guard::{f})"));
        let native = &model
            .records
            .get(*record)
            .ok_or_else(|| format!("GUARDED_OUTS: no event record {record}"))?
            .native;
        for name in *kinds {
            let kind = model
                .events
                .iter()
                .find(|k| k.name == *name && k.record == *record)
                .ok_or_else(|| format!("GUARDED_OUTS: no event {name} with {record}"))?
                .kind;
            let _ = writeln!(
                out,
                "    ({kind}, |e| unsafe {{ (*e.cast::<{native}>()).{field} }}.cast(), {when}, \"{capability}\", \"change {name}\"),"
            );
        }
    }
    let _ = writeln!(out, "];\n");
    Ok(())
}

/// `GUARDED_CANCELS`: the events whose cancellation needs a capability.
fn guarded_cancels(model: &Model, out: &mut String) -> Result<(), String> {
    let _ = writeln!(
        out,
        "/// The events whose cancellation needs a capability: the event kind, whether only taking\n/// it back does, the capability and what it does.\npub const GUARDED_CANCELS: &[(u32, bool, &str, &str)] = &["
    );
    for (name, back, capability) in GUARDED_CANCELS {
        let mut events = model.events.iter();
        let kind = events
            .find(|k| k.name == *name)
            .ok_or_else(|| format!("GUARDED_CANCELS: no event {name}"))?
            .kind;
        let _ = writeln!(
            out,
            "    ({kind}, {back}, \"{capability}\", \"decide {name}\"),"
        );
    }
    let _ = writeln!(out, "];\n");
    Ok(())
}

/// `CANCELLABLE`: the events a handler can cancel.
fn cancellable(model: &Model, out: &mut String) {
    let kinds: Vec<String> = model
        .events
        .iter()
        .filter(|k| k.cancellable)
        .map(|k| k.kind.to_string())
        .collect();
    let _ = writeln!(
        out,
        "/// The kinds of events a handler can cancel.\npub const CANCELLABLE: &[u32] = &[{}];\n",
        kinds.join(", ")
    );
}

/// `GUARDED_EVENTS`: the events that need a capability; `COMMAND_LINES`: those with a command
/// line.
fn guarded_events(model: &Model, out: &mut String) -> Result<(), String> {
    let find = |name: &str| {
        let mut events = model.events.iter();
        events
            .find(|k| k.name == name)
            .ok_or_else(|| format!("GUARDED_EVENTS: no event {name}"))
    };
    let _ = writeln!(
        out,
        "/// The events a guest gets only with a capability: the kind, the capability and what it\n/// does.\npub const GUARDED_EVENTS: &[(u32, &str, &str)] = &["
    );
    for (name, capability) in GUARDED_EVENTS {
        let kind = find(name)?.kind;
        let _ = writeln!(out, "    ({kind}, \"{capability}\", \"getting {name}\"),");
    }
    let _ = writeln!(
        out,
        "];\n\n/// The events with a command line: the kind and the line.\npub const COMMAND_LINES: &[(u32, guard::Line)] = &["
    );
    for (name, field) in COMMAND_LINES {
        let event = find(name)?;
        let native = &model
            .records
            .get(&event.record)
            .ok_or_else(|| format!("COMMAND_LINES: no record of {name}"))?
            .native;
        let _ = writeln!(
            out,
            "    ({}, |e| unsafe {{ (*e.cast::<{native}>()).{field} }}),",
            event.kind
        );
    }
    let _ = writeln!(out, "];\n");
    Ok(())
}

fn out_fn(g: &Gen<'_>, out: &mut String, index: usize, o: &OutRecord, f: &OutFn) {
    let native = &o.native;
    let params: Vec<&CbParam> = f
        .params
        .iter()
        .filter(|p| !matches!(p.kind, CbKind::Ctx | CbKind::Sink))
        .collect();
    let mut names = vec!["slot".to_owned()];
    let mut types = vec!["u32".to_owned()];
    for p in &params {
        names.push(format!("w_{}", p.name));
        types.push(g.wit_ty(&p.ty));
    }
    let results = wit::cb_results(&f.params);
    let value_ty = match results.as_slice() {
        [] => "()".to_owned(),
        [one] => g.wit_ty(one),
        many => format!(
            "({})",
            many.iter()
                .map(|t| g.wit_ty(t))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    let text = params
        .iter()
        .find(|p| p.ty == Ty::Str && p.name == "text")
        .map_or("\"\"".to_owned(), |p| format!("&w_{}", p.name));
    let _ = writeln!(
        out,
        "    inst.func_wrap(\"{}\", move |mut store: StoreContextMut<'_, State>, ({}): ({},)| -> wasmtime::Result<(Result<{value_ty}, Error>,)> {{\n        Ok((rt::host_call(&mut store, |cx| {{\n            let o: &{native} = unsafe {{ rt::deref(cx.out({index}, slot)?.cast::<{native}>()) }}?;\n            guard::out(cx, core::ptr::from_ref(o).cast(), {text})?;",
        wit::out_fn_name(&o.name, f),
        names.join(", "),
        types.join(", ")
    );
    if o.name == "PacketOut" && f.field == "set" {
        let _ = writeln!(out, "            guard::packet_set(cx, &w_body)?;");
    }
    let mut args = vec!["o.state".to_owned()];
    // Callbacks the guest passes: kept by the layer until the guest stops (the host keeps
    // them without dropping them), passed with that as their data.
    let cbs: Vec<&CbParam> = f
        .params
        .iter()
        .filter(|p| matches!(p.ty, Ty::Callback { .. }))
        .collect();
    if !cbs.is_empty() {
        let fns: Vec<String> = cbs.iter().map(|p| format!("w_{}", p.name)).collect();
        let user = f
            .params
            .iter()
            .find(|p| p.ty == Ty::User)
            .map_or("0".to_owned(), |p| format!("w_{}", p.name));
        let _ = writeln!(
            out,
            "            let cb_user = if {} {{ core::ptr::null_mut() }} else {{ cx.kept_callback(&[{}], {user})? }};",
            fns.iter()
                .map(|f| format!("{f} == 0"))
                .collect::<Vec<_>>()
                .join(" && "),
            fns.join(", ")
        );
    }
    for p in &f.params {
        if let Ty::Callback { name, optional } = &p.ty {
            let target = format!(
                "cb_out_{}::{}_{} as {}",
                rust_snake(&kebab(&o.name)),
                f.field,
                p.name,
                g.model
                    .callbacks
                    .get(name)
                    .map_or_else(|| name.clone(), |c| c.native.clone())
            );
            let value = if *optional {
                format!("(w_{} != 0).then_some({target})", p.name)
            } else {
                let _ = writeln!(
                    out,
                    "            if w_{} == 0 {{ return Err(Fail::invalid(\"`{}` is required\")); }}",
                    p.name, p.name
                );
                target
            };
            let _ = writeln!(out, "            let a_{} = {value};", p.name);
            args.push(format!("a_{}", p.name));
            continue;
        }
        match p.kind {
            CbKind::Ctx => {
                let _ = writeln!(out, "            let a_{} = cx.ctx()?;", p.name);
                args.push(format!("a_{}", p.name));
            }
            CbKind::Value if p.ty == Ty::User && !cbs.is_empty() => {
                args.push("cb_user".to_owned());
            }
            CbKind::InOut => {
                let _ = writeln!(
                    out,
                    "            let mut a_{} = {};",
                    p.name,
                    g.to_native(&p.ty, &format!("&w_{}", p.name))
                );
                args.push(format!("&mut a_{}", p.name));
            }
            CbKind::Value => {
                let _ = writeln!(
                    out,
                    "            let a_{} = {};",
                    p.name,
                    g.to_native(&p.ty, &format!("&w_{}", p.name))
                );
                args.push(format!("a_{}", p.name));
            }
            _ => {
                let _ = writeln!(
                    out,
                    "            let a_{} = {{ let v = {}; v }};",
                    p.name,
                    g.to_native(&p.ty, &format!("&w_{}", p.name))
                );
                args.push(format!("&a_{}", p.name));
            }
        }
    }
    let call = format!(
        "unsafe {{ (o.{})({}) }}",
        raw_ident(&f.field),
        args.join(", ")
    );
    match f.ret {
        CbRet::Status => {
            let _ = writeln!(out, "            cx.status({call})?;");
        }
        CbRet::Bool | CbRet::Unit => {
            let _ = writeln!(out, "            let _ = {call};");
        }
    }
    let values: Vec<String> = f
        .params
        .iter()
        .filter(|p| p.kind == CbKind::InOut)
        .map(|p| g.from_native(&p.ty, &format!("&a_{}", p.name)))
        .collect();
    let value = match values.len() {
        0 => "()".to_owned(),
        1 => values[0].clone(),
        _ => format!("({})", values.join(", ")),
    };
    let _ = writeln!(out, "            Ok({value})\n        }}),))\n    }})?;");
}

/// `release`: frees a native handle of a kind (when a guest is removed).
fn release(model: &Model, out: &mut String) -> Result<(), String> {
    let _ = writeln!(
        out,
        "/// The names of the handle kinds, by index.\npub const HANDLE_KINDS: &[&str] = &[{}];\n",
        model
            .handles
            .iter()
            .map(|h| format!("\"{}\"", h.name))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let _ = writeln!(
        out,
        "/// The `none` value of each handle kind, by index.\npub const HANDLE_NONE: &[Option<u64>] = &[{}];\n",
        model
            .handles
            .iter()
            .map(|h| format!("{:?}", h.none))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let _ = writeln!(
        out,
        "/// Releases a native handle of kind `kind`.\npub fn release(tables: &Tables, plugin: soulshale_abi::PluginId, kind: usize, handle: u64) -> soulshale_abi::Status {{\n    match kind {{"
    );
    for (index, h) in model.handles.iter().enumerate() {
        let (iface, name) = h.release;
        let i = model
            .interfaces
            .iter()
            .find(|i| i.name == iface)
            .ok_or_else(|| format!("release of {}: no interface {iface}", h.name))?;
        let f = i
            .functions
            .iter()
            .find(|f| f.name == name)
            .ok_or_else(|| format!("release of {}: no function {iface}.{name}", h.name))?;
        if f.takes_ctx {
            return Err(format!(
                "release of {}: {iface}.{name} takes a context",
                h.name
            ));
        }
        let _ = writeln!(
            out,
            "        {index} => tables.{}.map_or(soulshale_abi::status::UNSUPPORTED, |t| unsafe {{ (t.{})(plugin, handle) }}),",
            raw_ident(i.area),
            raw_ident(name)
        );
    }
    let _ = writeln!(
        out,
        "        _ => soulshale_abi::status::INVALID_ARGUMENT,\n    }}\n}}"
    );
    Ok(())
}
