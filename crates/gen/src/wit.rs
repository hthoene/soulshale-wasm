//! The WIT packages guests build against, one per interface (`soulshale:<area>@2.<minor>.0`,
//! interface `api`) plus `soulshale:core` (shared types and the host's own functions) and the
//! root package `soulshale:guest` with the world `plugin` and the interfaces a guest exports.
//!
//! Mapping rules: the first parameter (`PluginId` or `Ctx`) is left out, the layer adds it;
//! `Status` and `out` become `result<T, error>`; `Str`, `Bytes` and `Items<T>` become `string`,
//! `list<u8>` and `list<T>`; records keep their fields without `size`; handles are `u64`
//! the layer translates per guest; callbacks are the index of a guest function (`u32`) with
//! user data (`u64`), called back through the exports of `soulshale:guest/callbacks`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::model::{
    Callback, CbKind, CbParam, CbRet, Function, Interface, Model, OutFn, ParamKind, Ty,
};
use crate::names::{kebab, wit_ident};

/// A type in WIT.
pub fn ty(model: &Model, t: &Ty) -> String {
    match t {
        Ty::Prim(p) | Ty::Slot(p) => p.wit().to_owned(),
        Ty::Bool => "bool".to_owned(),
        Ty::Alias(_, p) => p.wit().to_owned(),
        Ty::Handle(_) => "u64".to_owned(),
        Ty::Str => "string".to_owned(),
        Ty::Bytes => "list<u8>".to_owned(),
        Ty::Record(r) | Ty::Ptr(r) => wit_ident(&model.wit_record(r)),
        Ty::List(t) | Ty::ListMut(t) => format!("list<{}>", ty(model, t)),
        Ty::Callback { .. } | Ty::Out(_) => "u32".to_owned(),
        Ty::User => "u64".to_owned(),
    }
}

/// Documentation as WIT comments: links of the ABI's documentation become code.
pub(crate) fn docs(out: &mut String, indent: &str, lines: &[&str]) {
    for line in lines {
        let mut text = String::new();
        let mut rest = line.strip_prefix(' ').unwrap_or(line);
        while let Some(start) = rest.find("[`") {
            text.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            let Some(end) = after.find("`]") else {
                text.push_str(&rest[start..]);
                rest = "";
                break;
            };
            text.push_str(&after[..=end]);
            rest = &after[end + 2..];
            if rest.starts_with('(')
                && let Some(close) = rest.find(')')
            {
                rest = &rest[close + 1..];
            }
        }
        text.push_str(rest);
        let text = text.trim_end();
        if text.is_empty() {
            let _ = writeln!(out, "{indent}///");
        } else {
            let _ = writeln!(out, "{indent}/// {text}");
        }
    }
}

/// The package version of an interface or of the core.
pub fn version(minor: u16) -> String {
    format!("2.{minor}.0")
}

/// The package of a unit (`core` or an area).
pub fn package(unit: &str) -> String {
    format!("soulshale:{}", kebab(unit))
}

/// The full name of the interface that defines the records of a unit, with its version.
fn defining_interface(model: &Model, unit: &str) -> String {
    if unit == "core" {
        format!("soulshale:core/types@{}", version(model.core_minor))
    } else {
        let minor = model
            .interfaces
            .iter()
            .find(|i| i.area == unit)
            .map_or(0, |i| i.minor);
        format!("{}/api@{}", package(unit), version(minor))
    }
}

/// `use` lines for the records `types` name, except those of `unit`.
pub(crate) fn uses(out: &mut String, model: &Model, unit: &str, types: &BTreeSet<String>) {
    let mut by_unit: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for t in types {
        let (owner, name) = if let Some(r) = model.records.get(t) {
            (r.unit.clone(), wit_ident(&model.wit_record(t)))
        } else {
            ("core".to_owned(), t.clone())
        };
        if owner != unit {
            by_unit.entry(owner).or_default().insert(name);
        }
    }
    for (owner, names) in by_unit {
        let list: Vec<&str> = names.iter().map(String::as_str).collect();
        let _ = writeln!(
            out,
            "    use {}.{{{}}};",
            defining_interface(model, &owner),
            list.join(", ")
        );
    }
}

/// The names a type needs: records by their ABI name, core aliases by their WIT name.
pub(crate) fn needs(t: &Ty, out: &mut BTreeSet<String>) {
    match t {
        Ty::Record(r) | Ty::Ptr(r) => {
            out.insert(r.clone());
        }
        Ty::List(t) | Ty::ListMut(t) => needs(t, out),
        _ => {}
    }
}

fn record(out: &mut String, model: &Model, name: &str) {
    let Some(r) = model.records.get(name) else {
        return;
    };
    docs(out, "    ", r.docs);
    let _ = writeln!(out, "    record {} {{", wit_ident(&model.wit_record(name)));
    for f in r.fields.iter().filter(|f| !f.is_size()) {
        docs(out, "        ", f.docs);
        let _ = writeln!(
            out,
            "        {}: {},",
            wit_ident(&kebab(&f.name)),
            ty(model, &f.ty)
        );
    }
    let _ = writeln!(out, "    }}\n");
}

/// The WIT types of a function's results: `InOut` values, filled lists, then the result.
pub fn results(f: &Function) -> Vec<Ty> {
    let mut out: Vec<Ty> = f
        .params
        .iter()
        .filter(|p| p.kind == ParamKind::InOut)
        .map(|p| p.ty.clone())
        .collect();
    out.extend(
        f.params
            .iter()
            .filter(|p| p.kind == ParamKind::Fill)
            .map(|p| Ty::ListMut(Box::new(p.ty.clone()))),
    );
    out.extend(f.result.clone());
    out
}

/// `result<…, error>` of a list of result types.
pub(crate) fn result_of(model: &Model, types: &[Ty]) -> String {
    result_with(model, types, "error")
}

/// `result<…, err>` of a list of result types.
fn result_with(model: &Model, types: &[Ty], err: &str) -> String {
    match types {
        [] => format!("result<_, {err}>"),
        [one] => format!("result<{}, {err}>", ty(model, one)),
        many => format!(
            "result<tuple<{}>, {err}>",
            many.iter()
                .map(|t| ty(model, t))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// A parameter of a function in WIT.
pub(crate) fn param(model: &Model, p: &crate::model::Param) -> String {
    let t = match p.kind {
        ParamKind::Value | ParamKind::InOut => ty(model, &p.ty),
        ParamKind::Opt => format!("option<{}>", ty(model, &p.ty)),
        ParamKind::Fill => "u32".to_owned(),
        ParamKind::Ctx => "bool".to_owned(),
    };
    format!("{}: {t}", wit_ident(&kebab(&p.name)))
}

fn function(out: &mut String, model: &Model, f: &Function) {
    docs(out, "    ", f.docs);
    if f.params.iter().any(|p| p.kind == ParamKind::Fill) {
        let _ = writeln!(
            out,
            "    ///\n    /// A filled list's parameter is its capacity; the list comes back in the result."
        );
    }
    if f.params.iter().any(|p| p.kind == ParamKind::Ctx) {
        let _ = writeln!(
            out,
            "    ///\n    /// A context parameter is a flag: pass the running callback's context."
        );
    }
    let params: Vec<String> = f.params.iter().map(|p| param(model, p)).collect();
    let _ = writeln!(
        out,
        "    {}: func({}) -> {};\n",
        wit_ident(&kebab(&f.name)),
        params.join(", "),
        result_of(model, &results(f))
    );
}

/// The constants of a unit as documentation.
fn constants(out: &mut String, i: &Interface) {
    if i.consts.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "    ///\n    /// Constants (the native ABI's, by group):"
    );
    for c in i.consts {
        let _ = writeln!(out, "    /// - `{} = {}`", c.name, c.value);
    }
}

/// The package of an interface.
pub fn interface(model: &Model, i: &Interface) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "// Generated by soulshale-wasm-gen from the Soulshale plugin ABI; do not edit.\n"
    );
    let _ = writeln!(out, "package {}@{};\n", package(i.area), version(i.minor));
    docs(&mut out, "", i.docs);
    constants(&mut out, i);
    let _ = writeln!(out, "interface api {{");
    let mut used = BTreeSet::new();
    used.insert("error".to_owned());
    let own: Vec<&String> = model
        .records
        .values()
        .filter(|r| r.unit == i.area)
        .map(|r| &r.name)
        .collect();
    for r in &own {
        for f in &model.records[*r].fields {
            needs(&f.ty, &mut used);
        }
    }
    for f in i.functions.iter().filter(|f| f.excluded.is_none()) {
        for p in &f.params {
            needs(&p.ty, &mut used);
        }
        if let Some(r) = &f.result {
            needs(r, &mut used);
        }
    }
    let later = crate::later::results(model, i);
    let inputs = crate::later::inputs(model, i);
    let lists = later.iter().flat_map(|l| &l.fields);
    for f in lists.chain(inputs.iter().flat_map(|l| &l.fields)) {
        needs(&f.ty, &mut used);
    }
    uses(&mut out, model, i.area, &used);
    out.push('\n');
    for r in own {
        record(&mut out, model, r);
    }
    let mut seen = BTreeSet::new();
    for l in later.iter().filter(|l| seen.insert(l.wit_record(model))) {
        crate::later::list_record(&mut out, model, l);
    }
    for f in i.functions.iter().filter(|f| f.excluded.is_none()) {
        function(&mut out, model, f);
    }
    for l in &later {
        crate::later::list_function(&mut out, model, l);
    }
    for l in &inputs {
        crate::later::input_function(&mut out, model, l);
    }
    let _ = writeln!(out, "}}");
    out
}

/// The WIT name of an out record's function (`text-out-set`).
pub fn out_fn_name(record: &str, f: &OutFn) -> String {
    format!("{}-{}", kebab(record), kebab(&f.field))
}

/// The results of a callback or out function: `InOut` values, the slots of read records and
/// sink lists.
pub fn cb_results(params: &[CbParam]) -> Vec<Ty> {
    params
        .iter()
        .flat_map(|p| match p.kind {
            CbKind::InOut => vec![p.ty.clone()],
            CbKind::Sink => vec![Ty::List(Box::new(p.ty.clone()))],
            _ => p.slots.iter().map(|(_, s)| Ty::Prim(*s)).collect(),
        })
        .collect()
}

/// The parameters of a callback or out function in WIT (contexts left out).
fn cb_params(model: &Model, params: &[CbParam]) -> Vec<String> {
    params
        .iter()
        .filter(|p| !matches!(p.kind, CbKind::Ctx | CbKind::Sink))
        .map(|p| format!("{}: {}", wit_ident(&kebab(&p.name)), ty(model, &p.ty)))
        .collect()
}

/// The package `soulshale:core`: shared types and the host's own functions.
pub fn core(model: &Model) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "// Generated by soulshale-wasm-gen from the Soulshale plugin ABI; do not edit.\n"
    );
    let _ = writeln!(
        out,
        "package soulshale:core@{};\n",
        version(model.core_minor)
    );
    let _ = writeln!(out, "/// Types every interface shares.");
    let core_consts = soulshale_abi::CORE.consts;
    if !core_consts.is_empty() {
        let _ = writeln!(out, "///\n/// Constants (the native ABI's, by group):");
        for c in core_consts {
            let _ = writeln!(out, "/// - `{} = {}`", c.name, c.value);
        }
    }
    let _ = writeln!(out, "interface types {{");
    let _ = writeln!(
        out,
        "    /// A failed call: its status code (`status`) and the reason as text.\n    record error {{\n        code: s32,\n        message: string,\n    }}\n"
    );
    out.push('\n');
    for r in model.records.values().filter(|r| r.unit == "core") {
        record(&mut out, model, &r.name);
    }
    let _ = writeln!(out, "}}\n");
    let _ = writeln!(
        out,
        "/// What the layer itself offers: the log, the plugin's capabilities, and the out slots handlers\n/// write results through (valid during the callback that passed the slot)."
    );
    let _ = writeln!(out, "interface host {{");
    let mut used = BTreeSet::new();
    used.insert("error".to_owned());
    for o in model.outs.values() {
        for f in &o.fns {
            for p in &f.params {
                needs(&p.ty, &mut used);
            }
        }
    }
    let list: Vec<String> = used
        .iter()
        .map(|t| {
            if model.records.contains_key(t) {
                wit_ident(&model.wit_record(t))
            } else {
                t.clone()
            }
        })
        .collect();
    let _ = writeln!(out, "    use types.{{{}}};\n", list.join(", "));
    let _ = writeln!(
        out,
        "    /// Logs a message under the plugin's name (`level` from `log-level`).\n    log: func(level: u32, message: string);\n"
    );
    let _ = writeln!(
        out,
        "    /// What the byte sink `slot` received during the call before: a `ByteSink` a guest passes\n    /// in a record of a call is buffered by the layer and taken with this after the call.\n    take-bytes: func(slot: u32) -> list<u8>;\n"
    );
    let _ = writeln!(
        out,
        "    /// Whether the plugin has a capability (`commands.watch`), such as one its manifest names in\n    /// `optional-permissions`. Needs no capability itself. A layer up to 0.1.5 does not load a\n    /// plugin that imports this.\n    granted: func(capability: string) -> bool;\n"
    );
    for o in model.outs.values() {
        for f in &o.fns {
            let mut params = vec!["slot: u32".to_owned()];
            params.extend(cb_params(model, &f.params));
            let _ = writeln!(
                out,
                "    /// `{}.{}` of the out slot `slot`.\n    {}: func({}) -> {};\n",
                o.name,
                f.field,
                out_fn_name(&o.name, f),
                params.join(", "),
                result_of(model, &cb_results(&f.params))
            );
        }
    }
    let _ = writeln!(out, "}}");
    out
}

/// The WIT name of the export for a callback type (`task-fn`).
pub fn callback_name(c: &Callback) -> String {
    kebab(&c.name)
}

/// The WIT name of the import for a changed event record (`changed-player-join-event`).
pub fn event_changed(record: &str) -> String {
    format!("changed-{}", kebab(record))
}

/// The WIT name of the export for the handlers of an event record (`on-player-join-event`).
pub fn event_export(record: &str) -> String {
    format!("on-{}", kebab(record))
}

/// The result type of a callback export.
pub fn callback_result(model: &Model, c: &Callback) -> Option<String> {
    let outs = cb_results(&c.params);
    match c.ret {
        // A failure is its status code alone: the reason comes from `last-error`, so a
        // callback's result holds no string and needs no clean-up call.
        CbRet::Status => Some(result_with(model, &outs, "s32")),
        CbRet::Bool => Some("bool".to_owned()),
        CbRet::Unit => match outs.as_slice() {
            [] => None,
            [one] => Some(ty(model, one)),
            many => Some(format!(
                "tuple<{}>",
                many.iter()
                    .map(|t| ty(model, t))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        },
    }
}

/// The root package: the interfaces a guest exports and the world `plugin`.
pub fn guest(model: &Model) -> String {
    guest_with(model, true)
}

/// [`guest`], with `on-packed-inline` or without it: the layer delivers packed events as a
/// `list<u8>` to a guest that lacks it (Go cannot export a function with that many parameters).
pub fn guest_with(model: &Model, inline: bool) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "// Generated by soulshale-wasm-gen from the Soulshale plugin ABI; do not edit.\n"
    );
    let _ = writeln!(out, "package soulshale:guest;\n");
    let _ = writeln!(
        out,
        "/// The functions the layer calls back: one per callback type, and one per event record\n/// for the handlers of its kinds. `callback` is the index of the guest function the guest\n/// registered, `user` its data; the layer passes both back unchanged. A failed callback\n/// answers its status code; the layer asks `last-error` for the reason."
    );
    let _ = writeln!(out, "interface callbacks {{");
    let mut used = BTreeSet::new();
    for c in model.callbacks.values() {
        for p in &c.params {
            needs(&p.ty, &mut used);
        }
    }
    for r in &model.event_records {
        used.insert(r.clone());
    }
    uses(&mut out, model, "guest", &used);
    out.push('\n');
    let _ = writeln!(
        out,
        "    /// The reason of the last callback that failed.\n    last-error: func() -> string;\n"
    );
    if inline {
        inline_export(&mut out);
    }
    for c in model.callbacks.values() {
        if c.params.iter().any(|p| p.kind == CbKind::Event) {
            continue;
        }
        docs(&mut out, "    ", c.docs);
        for p in c.params.iter().filter(|p| p.may_lack()) {
            let _ = writeln!(
                out,
                "    /// `{}` with both halves 0 stands for \"no player\" (`plugin-info.flags`, bit 31).",
                wit_ident(&p.name)
            );
        }
        let mut params = vec!["callback: u32".to_owned(), "user: u64".to_owned()];
        params.extend(cb_params(model, &c.params));
        let result = callback_result(model, c)
            .map(|r| format!(" -> {r}"))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "    {}: func({}){result};\n",
            callback_name(c),
            params.join(", ")
        );
    }
    for r in &model.event_records {
        let name = wit_ident(&model.wit_record(r));
        let (what, ty) = if crate::packed::is_packed(model, r) {
            ("packed (see the layer's docs)", "list<u8>".to_owned())
        } else {
            ("", name.clone())
        };
        let _ = writeln!(
            out,
            "    /// A handler (`EventFn`) of an event whose record is `{name}`{what}: answers its\n    /// status. When the handler changed the record, the guest passes it to `{}` first.\n    {}: func(callback: u32, user: u64, event: {ty}) -> s32;\n",
            event_changed(r),
            event_export(r)
        );
    }
    let _ = writeln!(out, "}}\n");
    let _ = writeln!(
        out,
        "/// What a handler changed in the record of the running event: the layer writes back what a\n/// native handler may write.\ninterface event-changes {{"
    );
    uses(&mut out, model, "guest", &used);
    out.push('\n');
    for r in &model.event_records {
        let _ = writeln!(
            out,
            "    /// The changed `{}` of the running event.\n    {}: func(event: {});\n",
            wit_ident(&model.wit_record(r)),
            event_changed(r),
            wit_ident(&model.wit_record(r))
        );
    }
    let _ = writeln!(out, "}}\n");
    let _ = writeln!(out, "{}", crate::later::interface(model));
    let _ = writeln!(
        out,
        "{}",
        r#"/// The plugin's lifecycle, as the native `PluginInfo` has it.
interface lifecycle {
    use soulshale:core/types@CORE.{error, owner};

    /// What the plugin reports about itself (its `PluginInfo`).
    record plugin-info {
        /// The minor version of the ABI it was built against.
        abi-minor: u16,
        /// Bits of `plugin-flag`. Bit 31 is the guest adapter's own: it takes a player UUID of
        /// a callback with both halves 0 for "no player". Without the bit the layer does not call
        /// such a callback when there is no player.
        %flags: u32,
        /// The SDK that built it.
        sdk-version: string,
        /// The data version of a provider; 0 for none.
        data-version: s32,
        /// It keeps state over a reload (`save-state`).
        save-state: bool,
        /// It takes state over from the build before (`restore-state`).
        restore-state: bool,
    }

    /// The plugin's info; none when it exports no entry point.
    info: func() -> option<plugin-info>;
    /// `load`: fetch interfaces, register. `owner` is the owner this instance serves (one
    /// instance per owner for `threading = "per-owner"`; the global owner otherwise).
    load: func(owner: owner) -> result<_, error>;
    /// `enable`, after the worlds exist.
    enable: func() -> result<_, error>;
    /// `disable`, at shutdown or before a reload.
    disable: func() -> result<_, error>;
    /// The state to keep over a reload.
    save-state: func() -> result<list<u8>, error>;
    /// Takes over the state of the build before.
    restore-state: func(state: list<u8>) -> result<_, error>;
}
"#
        .replace("CORE", &version(model.core_minor))
    );
    let _ = writeln!(
        out,
        "/// A Soulshale plugin: imports every interface of the plugin API (a guest keeps only the\n/// functions it calls) and exports its callbacks and lifecycle."
    );
    let _ = writeln!(out, "world plugin {{");
    let _ = writeln!(
        out,
        "    import soulshale:core/host@{};",
        version(model.core_minor)
    );
    for i in model.interfaces.iter().filter(|i| !i.excluded()) {
        let _ = writeln!(
            out,
            "    import {}/api@{};",
            package(i.area),
            version(i.minor)
        );
    }
    let _ = writeln!(
        out,
        "    import event-changes;\n    import later-fields;\n    export callbacks;\n    export lifecycle;\n}}"
    );
    out
}

/// `on-packed-inline` of the callbacks.
fn inline_export(out: &mut String) {
    let _ = writeln!(
        out,
        "    /// The handler of a packed event record whose block fits {} bytes, so that it travels\n    /// in the parameters (no allocation in the guest): `head` is the callback index and the\n    /// record's number (`callback | number << 32`, numbered in the order of the `on-…-event`\n    /// functions below, from 0), the block is the first `len` bytes of the little-endian\n    /// words `w0` to `w{}`. Answers the status.\n    on-packed-inline: func(head: u64, user: u64, len: u32, {}) -> s32;\n",
        crate::packed::INLINE_WORDS * 8,
        crate::packed::INLINE_WORDS - 1,
        (0..crate::packed::INLINE_WORDS)
            .map(|i| format!("w{i}: u64"))
            .collect::<Vec<_>>()
            .join(", ")
    );
}

/// Every file of the WIT folder: (relative path, content).
pub fn files(model: &Model) -> Vec<(String, String)> {
    let mut files = vec![
        ("guest.wit".to_owned(), guest(model)),
        ("deps/soulshale-core/core.wit".to_owned(), core(model)),
    ];
    for i in model.interfaces.iter().filter(|i| !i.excluded()) {
        files.push((
            format!("deps/soulshale-{}/{}.wit", kebab(i.area), kebab(i.area)),
            interface(model, i),
        ));
    }
    files
}
