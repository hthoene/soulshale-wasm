//! Fields the plugin ABI added to a record after guests were built against it. The record keeps
//! its released shape ([`crate::released`]), so each such field has functions of its own, which
//! never change either and which only a guest that calls them imports:
//!
//! - In an event record: `login-event-handshake-host` in `soulshale:guest/later-fields` answers
//!   the field of the running event, and `set-…` writes one a handler may change.
//! - In a record a callback gets: `density-create-fn-world-uid`, likewise.
//! - In a record that one points to: `command-fn-invocation-sender-typed`, only to read, and
//!   `UNSUPPORTED` on a server whose record ends before it.
//! - In the records a function lists: `info-with-uid` beside `info` lists the same records, each
//!   with the fields added up to that one, all from one call of the server.
//! - In the record a function takes: `open-menu-with-placeless` beside `open-menu` takes them as
//!   parameters of their own, likewise.
//!
//! The guest adapter calls them itself, so a plugin built with the Rust or C SDK finds the
//! fields in its native records.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::model::{CbKind, Field, Function, Interface, Model, Param, ParamKind, Record, Ty};
use crate::names::{kebab, raw_ident, rust_camel, rust_snake, wit_ident};
use crate::rust::{Gen, field};
use crate::wit;

/// The most parameters of one callback whose records have later fields (`state::Frame::params`).
const MAX_PARAMS: usize = 2;

/// Later fields of event records a handler does not change, although it could in the server's
/// record: what they say comes from the server alone.
const READ_ONLY: &[(&str, &str)] = &[
    ("BanChangeEvent", "by"),
    ("BanChangeEvent", "by_player"),
    ("CommandMessageEvent", "command_kind"),
    ("CommandMessageEvent", "recipients_kind"),
    ("CommandMessageEvent", "recipients"),
    ("ConnectionCloseEvent", "joined"),
    ("PlayerJoinEvent", "reason"),
    ("ServerCommandEvent", "typed"),
    // Other handlers rely on it for their locks.
    ("PlayerTextEvent", "beside"),
    ("WhitelistChangeEvent", "by"),
    ("WhitelistChangeEvent", "by_player"),
];

/// Later fields a function that takes the record ignores: it gets no variant with them.
const IGNORED: &[(&str, &str)] = &[("Sender", "typed")];

fn listed(list: &[(&str, &str)], record: &str, f: &Field) -> bool {
    list.contains(&(record, f.name.as_str()))
}

/// The later fields a function that takes the record reads.
fn taken(r: &Record) -> impl Iterator<Item = &Field> {
    r.later().filter(|f| !listed(IGNORED, &r.name, f))
}

/// The records a record points to that have later fields, by the field that points there.
fn pointed<'a>(model: &'a Model, r: &'a Record) -> impl Iterator<Item = (&'a Field, &'a Record)> {
    r.fields.iter().filter_map(|f| match &f.ty {
        Ty::Ptr(to) => Some((f, model.records.get(to)?)).filter(|(_, r)| r.later().count() != 0),
        _ => None,
    })
}

/// A later field of the record a running callback got.
pub struct Later<'a> {
    /// The function that answers it.
    pub name: String,
    /// The function that writes it, for one the callback may change.
    pub set: Option<String>,
    /// The record.
    pub record: &'a Record,
    /// The field.
    pub field: &'a Field,
    /// What the record is: `the running event` or a callback's parameter.
    pub what: String,
    /// The function of the layer's runtime that finds the record.
    source: &'static str,
    /// The record's number there.
    number: usize,
    /// The record it finds and its field that points to `record`, when that is not itself the
    /// one.
    via: Option<(&'a Record, &'a Field)>,
}

/// Whether a callback that may change the record may change a field of this type (as
/// `Convert::write_back`).
fn writable(model: &Model, t: &Ty) -> bool {
    match t {
        Ty::ListMut(inner) => inner.is_plain(model),
        t => t.is_plain(model),
    }
}

/// The later fields of an event record.
pub fn of_event<'a>(model: &'a Model, record: &str) -> Vec<Later<'a>> {
    let number = model.event_records.iter().position(|r| r == record);
    let (Some(number), Some(r)) = (number, model.records.get(record)) else {
        return Vec::new();
    };
    r.later()
        .map(|f| {
            let name = format!("{}-{}", kebab(&r.name), kebab(&f.name));
            Later {
                set: (writable(model, &f.ty) && !listed(READ_ONLY, record, f))
                    .then(|| format!("set-{name}")),
                name,
                record: r,
                field: f,
                what: "the running event".to_owned(),
                source: "event_record",
                number,
                via: None,
            }
        })
        .collect()
}

/// The parameters of callbacks whose records, or those they point to, have later fields:
/// (callback, parameter), numbered by their place.
pub fn params(model: &Model) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    for c in model.callbacks.values() {
        for p in &c.params {
            if let (CbKind::In | CbKind::InOut, Ty::Record(r)) = (p.kind, &p.ty)
                && model
                    .records
                    .get(r)
                    .is_some_and(|r| r.later().count() + pointed(model, r).count() != 0)
            {
                out.push((c.name.as_str(), p.name.as_str()));
            }
        }
    }
    out
}

/// The later fields of the record a callback gets as the parameter `param`.
pub fn of_param<'a>(model: &'a Model, callback: &str, param: &str) -> Vec<Later<'a>> {
    let number = params(model)
        .iter()
        .position(|(c, p)| *c == callback && *p == param);
    let found = model
        .callbacks
        .get(callback)
        .and_then(|c| c.params.iter().find(|p| p.name == param));
    let (Some(number), Some(p)) = (number, found) else {
        return Vec::new();
    };
    let Ty::Record(name) = &p.ty else {
        return Vec::new();
    };
    let Some(r) = model.records.get(name) else {
        return Vec::new();
    };
    let what = format!("`{param}` in the running `{}`", kebab(callback));
    let base = format!("{}-{}", kebab(callback), kebab(param));
    let mut out: Vec<Later<'a>> = r
        .later()
        .map(|f| {
            let name = format!("{base}-{}", kebab(&f.name));
            // What a slot points to is the callback's to change.
            let set =
                matches!(f.ty, Ty::Slot(_)) || p.kind == CbKind::InOut && writable(model, &f.ty);
            Later {
                set: set.then(|| format!("set-{name}")),
                name,
                record: r,
                field: f,
                what: what.clone(),
                source: "param_record",
                number,
                via: None,
            }
        })
        .collect();
    for (to, record) in pointed(model, r) {
        out.extend(record.later().map(|f| Later {
            name: format!("{base}-{}-{}", kebab(&to.name), kebab(&f.name)),
            set: None,
            record,
            field: f,
            what: format!("the `{}` of {what}", kebab(&to.name)),
            source: "param_record",
            number,
            via: Some((r, to)),
        }));
    }
    out
}

/// Every later field of the records callbacks get.
fn all(model: &Model) -> Vec<Later<'_>> {
    let events = model.event_records.iter();
    let mut out: Vec<Later<'_>> = events.flat_map(|r| of_event(model, r)).collect();
    for (callback, param) in params(model) {
        out.extend(of_param(model, callback, param));
    }
    out
}

/// A function that lists records with their later fields.
pub struct LaterList<'a> {
    /// Its name in WIT.
    pub name: String,
    /// The function that lists the records alone.
    pub function: &'a Function,
    /// The record.
    pub record: &'a Record,
    /// The later fields it adds, in the ABI's order.
    pub fields: Vec<&'a Field>,
}

impl LaterList<'_> {
    /// The name of its record in WIT: the released one and the later fields.
    pub fn wit_record(&self, model: &Model) -> String {
        let last = self.fields.last().map_or("", |f| f.name.as_str());
        format!(
            "{}-with-{}",
            model.wit_record(&self.record.name),
            kebab(last)
        )
    }
}

/// The functions of `i` that list records with their later fields: one for each such field, with
/// those before it.
pub fn results<'a>(model: &'a Model, i: &'a Interface) -> Vec<LaterList<'a>> {
    i.functions
        .iter()
        .filter(|f| f.excluded.is_none())
        .flat_map(|f| of_result(model, f))
        .collect()
}

/// [`results`] of one function; the last one has every later field.
pub fn of_result<'a>(model: &'a Model, f: &'a Function) -> Vec<LaterList<'a>> {
    let Some(Ty::List(inner)) = &f.result else {
        return Vec::new();
    };
    let Ty::Record(name) = &**inner else {
        return Vec::new();
    };
    let Some(record) = model.records.get(name) else {
        return Vec::new();
    };
    let fields: Vec<&Field> = record.later().collect();
    (1..=fields.len())
        .map(|n| LaterList {
            name: format!("{}-with-{}", kebab(&f.name), kebab(&fields[n - 1].name)),
            function: f,
            record,
            fields: fields[..n].to_vec(),
        })
        .collect()
}

/// A function that takes a record and its later fields.
pub struct LaterInput<'a> {
    /// Its name in WIT.
    pub name: String,
    /// The function that takes the record alone.
    pub function: &'a Function,
    /// The parameter with the record.
    pub param: &'a Param,
    /// The later fields it takes, in the ABI's order.
    pub fields: Vec<&'a Field>,
}

impl LaterInput<'_> {
    /// The name of a field's parameter in the generated code.
    pub fn arg(&self, f: &Field) -> String {
        format!("{}_{}", self.param.name, f.name)
    }
}

/// The functions of `i` that take a record and its later fields: one for each such field, with
/// those before it.
pub fn inputs<'a>(model: &'a Model, i: &'a Interface) -> Vec<LaterInput<'a>> {
    i.functions
        .iter()
        .filter(|f| f.excluded.is_none())
        .flat_map(|f| of_input(model, f))
        .collect()
}

/// [`inputs`] of one function; the last one takes every later field.
pub fn of_input<'a>(model: &'a Model, f: &'a Function) -> Vec<LaterInput<'a>> {
    let grown = |p: &&Param| matches!(&p.ty, Ty::Record(r) if model.records.get(r).is_some_and(|r| taken(r).next().is_some()));
    let mut params = f.params.iter().filter(grown);
    let (Some(param), None) = (params.next(), params.next()) else {
        return Vec::new();
    };
    let Ty::Record(name) = &param.ty else {
        return Vec::new();
    };
    let Some(record) = model.records.get(name) else {
        return Vec::new();
    };
    let fields: Vec<&Field> = taken(record).collect();
    // One variant of a function: not one for its records and one for its list.
    let fits = param.kind == ParamKind::Value
        && param.pointer
        && record.sized
        && fields
            .iter()
            .all(|f| f.ty == Ty::Str || f.ty.is_plain(model))
        && of_result(model, f).is_empty();
    if !fits {
        return Vec::new();
    }
    (1..=fields.len())
        .map(|n| LaterInput {
            name: format!("{}-with-{}", kebab(&f.name), kebab(&fields[n - 1].name)),
            function: f,
            param,
            fields: fields[..n].to_vec(),
        })
        .collect()
}

/// Checks that guests reach every later field wherever they meet its record.
///
/// # Errors
/// A later field without a function, or two functions of one name.
pub fn check(model: &Model) -> Result<(), String> {
    // `skip`: later fields that do not count.
    let grown_but = |t: &Ty, skip: &[(&str, &str)]| -> Option<String> {
        let mut names = Vec::new();
        t.records(&mut names);
        let mut seen = BTreeSet::new();
        while let Some(n) = names.pop() {
            let Some(r) = model.records.get(&n).filter(|_| seen.insert(n)) else {
                continue;
            };
            if let Some(f) = r.later().find(|f| !listed(skip, &r.name, f)) {
                return Some(format!("{}.{}", r.name, f.name));
            }
            for f in &r.fields {
                f.ty.records(&mut names);
            }
        }
        None
    };
    let grown = |t: &Ty| grown_but(t, &[]);
    // What a record holds besides its own later fields.
    let inside = |t: &Ty| -> Option<String> {
        let Ty::Record(r) = t else { return grown(t) };
        let r = model.records.get(r)?;
        r.fields.iter().chain(&r.late).find_map(|f| grown(&f.ty))
    };
    // What a record a callback gets holds besides its own later fields and those of the records
    // it points to.
    let beyond = |t: &Ty| -> Option<String> {
        let Ty::Record(r) = t else { return grown(t) };
        let r = model.records.get(r)?;
        r.fields.iter().chain(&r.late).find_map(|f| match &f.ty {
            Ty::Ptr(to) => inside(&Ty::Record(to.clone())),
            t => grown(t),
        })
    };
    let lost = |field: String, at: &str| {
        Err(format!(
            "guests do not reach {field} in {at}: records keep their released shape, so give it a \
             function in crates/gen/src/later.rs, or name it in EXCLUDED_FIELDS with the reason"
        ))
    };
    for r in &model.event_records {
        if let Some(f) = inside(&Ty::Record(r.clone())) {
            return lost(f, r);
        }
    }
    let outs = model.outs.values().flat_map(|o| &o.fns);
    for (name, p) in outs.flat_map(|f| f.params.iter().map(move |p| (&f.ty, p))) {
        if let Some(f) = grown(&p.ty) {
            return lost(f, name);
        }
    }
    for c in model.callbacks.values() {
        for p in c.params.iter().filter(|p| p.kind != CbKind::Event) {
            let found = match p.kind {
                CbKind::In | CbKind::InOut => beyond(&p.ty),
                _ => grown(&p.ty),
            };
            if let Some(f) = found {
                return lost(f, &c.name);
            }
            // `rt::param_record` reads the size.
            if let Ty::Record(r) = &p.ty
                && let Some(r) = model.records.get(r).filter(|r| !r.sized)
                && let Some(f) = r.later().next()
            {
                return lost(format!("{}.{}", r.name, f.name), &c.name);
            }
        }
        let grown = params(model).iter().filter(|(n, _)| *n == c.name).count();
        if grown > MAX_PARAMS {
            return Err(format!("{}: {grown} parameters with later fields", c.name));
        }
    }
    for i in &model.interfaces {
        for f in i.functions.iter().filter(|f| f.excluded.is_none()) {
            let at = format!("{}.{}", i.name, f.name);
            let input = of_input(model, f).pop().map(|l| l.param.name.as_str());
            let lacks = |p: &Param| match input {
                Some(name) if name == p.name => inside(&p.ty),
                _ => grown_but(&p.ty, IGNORED),
            };
            if let Some(field) = f.params.iter().find_map(lacks) {
                return lost(field, &at);
            }
            // A list beside nothing else: what `info-with-uid` answers.
            let alone = !f
                .params
                .iter()
                .any(|p| matches!(p.kind, ParamKind::InOut | ParamKind::Fill))
                && !f.registers;
            let found = match &f.result {
                Some(Ty::List(t)) if alone => inside(t),
                Some(t) => grown(t),
                None => None,
            };
            if let Some(field) = found {
                return lost(field, &at);
            }
        }
        let mut names: BTreeSet<String> = i.functions.iter().map(|f| kebab(&f.name)).collect();
        let lists = results(model, i).into_iter().map(|f| f.name);
        for name in lists.chain(inputs(model, i).into_iter().map(|f| f.name)) {
            if !names.insert(name.clone()) {
                return Err(format!("{} has two functions `{name}`", i.name));
            }
        }
    }
    let mut names = BTreeSet::new();
    for f in all(model) {
        for name in f.set.into_iter().chain([f.name]) {
            if !names.insert(name.clone()) {
                return Err(format!("two later fields with the function `{name}`"));
            }
        }
    }
    Ok(())
}

/// The names of every later field guests reach, and whether it is an out record.
pub fn names(model: &Model) -> Vec<(String, bool)> {
    let records = model.records.values();
    records
        .flat_map(|r| {
            r.later()
                .map(|f| (format!("{}.{}", r.name, f.name), matches!(f.ty, Ty::Out(_))))
        })
        .collect()
}

/// The WIT interface `later-fields` of the guest package.
pub fn interface(model: &Model) -> String {
    let all = all(model);
    let mut out = String::from(
        "/// The fields the server added to a record after its release, of the record the running\n/// callback got: records keep their shape, so that plugins keep loading without a rebuild.\n/// Outside a callback with that record they answer `WRONG_PHASE`.\ninterface later-fields {\n",
    );
    let mut used = BTreeSet::from(["error".to_owned()]);
    for f in &all {
        wit::needs(&f.field.ty, &mut used);
    }
    wit::uses(&mut out, model, "guest", &used);
    out.push('\n');
    for f in &all {
        let ty = wit::ty(model, &f.field.ty);
        let _ = writeln!(
            out,
            "    /// `{}` of {}{}.",
            f.field.name,
            f.what,
            if f.source == "event_record" {
                format!(", a `{}`", wit_ident(&model.wit_record(&f.record.name)))
            } else {
                String::new()
            }
        );
        wit::docs(&mut out, "    ", f.field.docs);
        let _ = writeln!(out, "    {}: func() -> result<{ty}, error>;\n", f.name);
        if let Some(set) = &f.set {
            let _ = writeln!(
                out,
                "    /// Changes `{}` of {}, where its description says that a handler may.\n    {set}: func(value: {ty}) -> result<_, error>;\n",
                f.field.name, f.what
            );
        }
    }
    out.push_str("}\n");
    out
}

/// The WIT record of a [`LaterList`].
pub fn list_record(out: &mut String, model: &Model, l: &LaterList<'_>) {
    let record = l.wit_record(model);
    let base = wit_ident(&model.wit_record(&l.record.name));
    let _ = writeln!(
        out,
        "    /// `{base}` with fields the server added after its release.\n    record {} {{\n        /// The record as released.\n        {base}: {base},",
        wit_ident(&record)
    );
    for f in &l.fields {
        wit::docs(out, "        ", f.docs);
        let _ = writeln!(
            out,
            "        {}: {},",
            wit_ident(&kebab(&f.name)),
            wit::ty(model, &f.ty)
        );
    }
    let _ = writeln!(out, "    }}\n");
}

/// The WIT function of a [`LaterList`].
pub fn list_function(out: &mut String, model: &Model, l: &LaterList<'_>) {
    let params: Vec<String> = l
        .function
        .params
        .iter()
        .map(|p| wit::param(model, p))
        .collect();
    let _ = writeln!(
        out,
        "    /// `{}` with fields the server added to its records later.\n    {}: func({}) -> result<list<{}>, error>;\n",
        wit_ident(&kebab(&l.function.name)),
        wit_ident(&l.name),
        params.join(", "),
        wit_ident(&l.wit_record(model))
    );
}

/// The WIT function of a [`LaterInput`].
pub fn input_function(out: &mut String, model: &Model, l: &LaterInput<'_>) {
    let name = wit_ident(&kebab(&l.function.name));
    let _ = writeln!(
        out,
        "    /// `{name}` with fields the server added to `{}` later:",
        kebab(&l.param.name)
    );
    let mut params: Vec<String> = l
        .function
        .params
        .iter()
        .map(|p| wit::param(model, p))
        .collect();
    for f in &l.fields {
        let param = wit_ident(&kebab(&l.arg(f)));
        let _ = writeln!(out, "    ///\n    /// `{param}`:");
        wit::docs(out, "    ", f.docs);
        params.push(format!("{param}: {}", wit::ty(model, &f.ty)));
    }
    let _ = writeln!(
        out,
        "    {}: func({}) -> {};\n",
        wit_ident(&l.name),
        params.join(", "),
        wit::result_of(model, &wit::results(l.function))
    );
}

/// The guest's statements that read the later fields from the record `v_<param>`, which ends
/// before them in a plugin with an older SDK, and the arguments they give.
pub fn guest_input(g: &Gen<'_>, out: &mut String, l: &LaterInput<'_>) -> Vec<String> {
    let v = format!("v_{}", l.param.name);
    let n = g.native_ty(&l.param.ty);
    let mut args = Vec::new();
    for f in &l.fields {
        let (a, name) = (format!("a_{}", l.arg(f)), raw_ident(&f.name));
        let _ = writeln!(
            out,
            "            let {a} = if {v}.size as usize >= core::mem::offset_of!({n}, {name}) + core::mem::size_of::<{}>() {{ {} }} else {{ Default::default() }};",
            g.native_ty(&f.ty),
            g.from_native(&f.ty, &format!("&{v}.{name}"))
        );
        // `wit-bindgen` borrows texts.
        args.push(if f.ty.is_copy(g.model) {
            a
        } else {
            format!("&{a}")
        });
    }
    args
}

/// The host's types of the records of [`results`].
pub fn host_types(g: &Gen<'_>, out: &mut String) {
    let mut seen = BTreeSet::new();
    let lists = g.model.interfaces.iter().flat_map(|i| results(g.model, i));
    for l in lists.filter(|l| seen.insert(l.wit_record(g.model))) {
        let base = g.model.wit_record(&l.record.name);
        let _ = writeln!(
            out,
            "#[derive(Clone, Debug, ComponentType, Lift, Lower)]\n#[component(record)]\npub struct {} {{\n    #[component(name = \"{base}\")]\n    pub {}: {},",
            rust_camel(&l.wit_record(g.model)),
            rust_snake(&base),
            g.record_path(&l.record.name)
        );
        for f in &l.fields {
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

/// The expression that makes the record of a [`LaterList`] from the native record `v`.
pub fn host_element(g: &Gen<'_>, l: &LaterList<'_>) -> String {
    let mut fields = vec![format!(
        "{}: Convert::from_native(v, cx)?",
        rust_snake(&g.model.wit_record(&l.record.name))
    )];
    for f in &l.fields {
        // `read` names the record `n`.
        let value = g.from_native(&f.ty, &g.read(l.record, f));
        fields.push(format!("{}: {value}", field(&f.name)));
    }
    format!(
        "{{ let n = v; {} {{ {} }} }}",
        rust_camel(&l.wit_record(g.model)),
        fields.join(", ")
    )
}

/// The expression that makes the native record from an element `v` of a [`LaterList`].
pub fn guest_element(g: &Gen<'_>, l: &LaterList<'_>) -> String {
    let base = rust_snake(&g.model.wit_record(&l.record.name));
    let mut out = format!("{{ let mut n = Convert::to_native(&v.{base}, cx)?; ");
    for f in &l.fields {
        let value = g.to_native(&f.ty, &format!("&v.{}", field(&f.name)));
        let _ = write!(out, "n.{} = {value}; ", raw_ident(&f.name));
    }
    out.push_str("n }");
    out
}

/// The host's `link_later`: the functions of `later-fields`.
pub fn host(g: &Gen<'_>, out: &mut String) {
    let _ = writeln!(
        out,
        "/// The later fields of the records callbacks get.\n#[allow(unused_variables, clippy::needless_question_mark)]\nfn link_later(linker: &mut Linker<State>) -> wasmtime::Result<()> {{\n    let mut inst = linker.instance(\"soulshale:guest/later-fields\")?;"
    );
    for f in all(g.model) {
        let ty = g.wit_ty(&f.field.ty);
        let got = f.via.map_or(f.record, |(r, _)| r);
        let mut find = format!("rt::{}::<{}>(cx, {})?", f.source, got.native, f.number);
        if let Some((_, to)) = f.via {
            let to = raw_ident(&to.name);
            // In the `unsafe` of the read below: such a field has no `set`.
            find = format!("{{ let n = {find}; rt::pointed((*n).{to})? }}");
        }
        let _ = writeln!(
            out,
            "    inst.func_wrap(\"{}\", |mut store: StoreContextMut<'_, State>, (): ()| -> wasmtime::Result<(Result<{ty}, Error>,)> {{\n        Ok((rt::later_call(&mut store, |cx| {{\n            let n = unsafe {{ &*{find} }};\n            Ok({})\n        }}),))\n    }})?;",
            f.name,
            match &f.field.ty {
                // The server's `*const` too.
                Ty::Slot(p) => format!(
                    "unsafe {{ rt::slot(n.{} as *mut {}) }}",
                    raw_ident(&f.field.name),
                    p.rust()
                ),
                t => g.from_native(t, &g.read(f.record, f.field)),
            }
        );
        let Some(set) = &f.set else { continue };
        let name = raw_ident(&f.field.name);
        let write = match &f.field.ty {
            Ty::Slot(_) => format!("unsafe {{ rt::set_slot((*n).{name}, w) }};"),
            Ty::ListMut(inner) => format!(
                "for (d, s) in unsafe {{ rt::slice_mut((*n).{name}.ptr, (*n).{name}.len) }}.iter_mut().zip(w.iter()) {{ *d = {}; }}",
                g.to_native(inner, "s")
            ),
            t => format!(
                "let v = {};\n            unsafe {{ (*n).{name} = v }};",
                g.to_native(t, "&w")
            ),
        };
        let _ = writeln!(
            out,
            "    inst.func_wrap(\"{set}\", |mut store: StoreContextMut<'_, State>, (w,): ({ty},)| -> wasmtime::Result<(Result<(), Error>,)> {{\n        Ok((rt::later_call(&mut store, |cx| {{\n            let n = {find};\n            {write}\n            Ok(())\n        }}),))\n    }})?;",
        );
    }
    let _ = writeln!(out, "    Ok(())\n}}\n");
}

/// The argument of `Entry::set_params` for a callback, if it has parameters with later fields.
pub fn host_params(model: &Model, callback: &str) -> Option<String> {
    let mut slots: Vec<String> = params(model)
        .iter()
        .enumerate()
        .filter(|(_, (c, _))| *c == callback)
        .map(|(number, (_, p))| {
            format!("(crate::state::Raw(p_{p} as *const core::ffi::c_void), {number})")
        })
        .collect();
    if slots.is_empty() {
        return None;
    }
    slots.resize(MAX_PARAMS, "rt::NO_RECORD".to_owned());
    Some(format!("[{}]", slots.join(", ")))
}

/// The guest's statements that fill the later fields of the native record `n`.
pub fn guest_fill(g: &Gen<'_>, out: &mut String, later: &[Later<'_>], n: &str) {
    for f in later {
        // The server changes what a slot of an event points to during the call; a copy would not.
        if matches!(f.field.ty, Ty::Slot(_)) && f.set.is_none() {
            continue;
        }
        // The record it points to is kept for the call, so a changed copy takes its place.
        if let Some((_, to)) = f.via {
            let _ = writeln!(
                out,
                "            if let Ok(v) = w::guest::later_fields::{}() {{ let v = unsafe {{ &*cx.keep_out(v) }}; let mut r = unsafe {{ *{n}.{to} }}; r.{} = {}; {n}.{to} = cx.keep_out(r); }}",
                rust_snake(&f.name),
                raw_ident(&f.field.name),
                g.to_native(&f.field.ty, "v"),
                to = raw_ident(&to.name),
            );
            continue;
        }
        let _ = writeln!(
            out,
            "            {{ let v = w::guest::later_fields::{}().map_err(Fail::from)?; let v = unsafe {{ &*cx.keep_out(v) }}; {n}.{} = {}; }}",
            rust_snake(&f.name),
            raw_ident(&f.field.name),
            g.to_native(&f.field.ty, "v")
        );
    }
}

/// The guest's statements that pass on what a callback changed in the later fields of `n`;
/// `before` is the record before the call.
pub fn guest_give(g: &Gen<'_>, out: &mut String, later: &[Later<'_>], n: &str, before: &str) {
    for f in later {
        let Some(set) = &f.set else { continue };
        let name = raw_ident(&f.field.name);
        if matches!(f.field.ty, Ty::Slot(_)) {
            let _ = writeln!(
                out,
                "            w::guest::later_fields::{}(unsafe {{ rt::slot({n}.{name}) }}).map_err(Fail::from)?;",
                rust_snake(set)
            );
            continue;
        }
        let (a, b) = (format!("{before}.{name}"), format!("{n}.{name}"));
        let changed = match &f.field.ty {
            // Changed in place: `before` shares its elements.
            Ty::ListMut(_) => format!("{b}.len != 0"),
            Ty::Prim(p) if p.is_float() => format!("{a}.to_bits() != {b}.to_bits()"),
            Ty::Record(r) => format!("<{} as Convert>::changed(&{a}, &{b})", g.record_path(r)),
            _ => format!("{a} != {b}"),
        };
        let arg = if f.field.ty.is_copy(g.model) {
            "v"
        } else {
            "&v"
        };
        let _ = writeln!(
            out,
            "            if {changed} {{ let v = {}; w::guest::later_fields::{}({arg}).map_err(Fail::from)?; }}",
            g.from_native(&f.field.ty, &format!("&{b}")),
            rust_snake(set)
        );
    }
}

/// The guest's `Later` impls of the event records.
pub fn guest(g: &Gen<'_>, out: &mut String) {
    for r in &g.model.event_records {
        let later = of_event(g.model, r);
        let path = g.record_path(r);
        if later.is_empty() {
            let _ = writeln!(out, "impl rt::Later for {path} {{}}\n");
            continue;
        }
        let n = g.native_record(r);
        let _ = writeln!(
            out,
            "#[allow(unused_variables, clippy::needless_question_mark)]\nimpl rt::Later for {path} {{\n    fn fill(n: &mut {n}, cx: &mut Cx<'_>) -> Result<(), Fail> {{"
        );
        guest_fill(g, out, &later, "n");
        let _ = writeln!(
            out,
            "            Ok(())\n    }}\n\n    fn give(before: &{n}, n: &{n}, cx: &mut Cx<'_>) -> Result<(), Fail> {{"
        );
        guest_give(g, out, &later, "n", "before");
        let _ = writeln!(out, "            Ok(())\n    }}\n}}\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Prim;

    fn grow(model: &mut Model, record: &str) {
        let r = model.records.get_mut(record);
        r.unwrap_or_else(|| panic!("no record {record}"))
            .late
            .push(Field {
                name: "added".to_owned(),
                ty: Ty::Prim(Prim::U32),
                docs: &[],
            });
    }

    #[test]
    fn a_field_added_to_a_record_is_reachable() {
        let model = || Model::build().unwrap_or_else(|e| panic!("{e}"));
        // In an event and in a list it gets its functions by itself.
        let mut m = model();
        grow(&mut m, "PlayerJoinEvent");
        grow(&mut m, "WorldInfo");
        assert_eq!(check(&m), Ok(()));
        let wit = wit::files(&m);
        let has = |line: &str| wit.iter().any(|(_, text)| text.contains(line));
        assert!(has(
            "player-join-event-added: func() -> result<u32, error>;"
        ));
        assert!(has("set-player-join-event-added: func(value: u32)"));
        assert!(has("info-with-uid: func(") && has("info-with-added: func("));
        // A function that takes the record gets one that takes the field too.
        let mut m = model();
        grow(&mut m, "MenuSpec");
        assert_eq!(check(&m), Ok(()));
        let wit = wit::files(&m);
        assert!(wit.iter().any(|(_, text)| {
            text.contains("spec: menu-spec, spec-placeless: bool, spec-added: u32) -> result")
        }));
        // Somebody decides who may read it.
        let mut m = model();
        grow(&mut m, "PlayerJoinEvent");
        let error = crate::caps::check(&m).err().unwrap_or_default();
        assert!(error.contains("later: PlayerJoinEvent.added"), "{error}");
        // Where no function can give it, the build fails.
        let mut m = model();
        grow(&mut m, "CommandArg");
        let error = check(&m).err().unwrap_or_default();
        assert!(error.contains("CommandArg.added"), "{error}");
    }
}
