//! What the host glue and the guest adapter share: the Rust types of WIT values and the
//! conversions between WIT records and native records (`Convert` impls).
//!
//! Both sides implement the same `Convert` trait with their own `Cx`: the host translates
//! handles, turns callbacks into trampolines and out records into slots; the guest passes
//! handles as they are, turns function pointers into table indices and slots into out records.
//! The generated code names only `Cx`, `Fail`, `Convert` and the `rt` helpers of its side.

use std::fmt::Write as _;

use crate::model::{Model, Record, Ty};
use crate::names::{kebab, raw_ident, rust_camel, rust_snake};

/// The side the code runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The layer (wasmtime host).
    Host,
    /// The guest adapter (inside the component).
    Guest,
}

/// The code generator of one side.
pub struct Gen<'a> {
    /// The model.
    pub model: &'a Model,
    /// The side.
    pub side: Side,
}

/// The Rust name of a record field (as `wit-bindgen` and our derives write it).
pub fn field(name: &str) -> String {
    rust_snake(&kebab(name))
}

impl Gen<'_> {
    /// The index of a handle kind (the runtime's tables are in this order).
    pub fn handle_index(&self, kind: &str) -> usize {
        self.model
            .handles
            .iter()
            .position(|h| h.name == kind)
            .unwrap_or(usize::MAX)
    }

    /// The index of an out record (the runtime's slots are typed by it).
    pub fn out_index(&self, name: &str) -> usize {
        self.model
            .outs
            .keys()
            .position(|o| o == name)
            .unwrap_or(usize::MAX)
    }

    /// The Rust path of the WIT type of a record.
    pub fn record_path(&self, name: &str) -> String {
        let ty = rust_camel(&self.model.wit_record(name));
        match self.side {
            Side::Host => ty,
            Side::Guest => {
                let unit = self
                    .model
                    .records
                    .get(name)
                    .map_or("core", |r| r.unit.as_str());
                if unit == "core" {
                    format!("w::core::types::{ty}")
                } else {
                    format!("w::{}::api::{ty}", rust_snake(&kebab(unit)))
                }
            }
        }
    }

    /// The Rust type of a WIT value.
    pub fn wit_ty(&self, t: &Ty) -> String {
        match t {
            Ty::Prim(p) | Ty::Alias(_, p) | Ty::Slot(p) => p.rust().to_owned(),
            Ty::Bool => "bool".to_owned(),
            Ty::Handle(_) | Ty::User => "u64".to_owned(),
            Ty::Str => "String".to_owned(),
            Ty::Bytes => "Vec<u8>".to_owned(),
            Ty::Record(r) | Ty::Ptr(r) => self.record_path(r),
            Ty::List(t) | Ty::ListMut(t) => format!("Vec<{}>", self.wit_ty(t)),
            Ty::Callback { .. } | Ty::Out(_) => "u32".to_owned(),
        }
    }

    /// The native Rust type of a value.
    pub fn native_ty(&self, t: &Ty) -> String {
        match t {
            Ty::Prim(p) | Ty::Alias(_, p) => p.rust().to_owned(),
            Ty::Bool => "u32".to_owned(),
            Ty::Handle(_) => "u64".to_owned(),
            Ty::User => "*mut core::ffi::c_void".to_owned(),
            Ty::Str => "soulshale_abi::Str".to_owned(),
            Ty::Bytes => "soulshale_abi::Bytes".to_owned(),
            Ty::Record(r) => self.native_record(r),
            Ty::Ptr(r) => format!("*const {}", self.native_record(r)),
            Ty::Slot(p) => format!("*mut {}", p.rust()),
            Ty::List(t) => format!("soulshale_abi::Items<{}>", self.native_ty(t)),
            Ty::ListMut(t) => format!("soulshale_abi::ItemsMut<{}>", self.native_ty(t)),
            Ty::Callback { name, optional } => {
                let path = self
                    .model
                    .callbacks
                    .get(name)
                    .map_or_else(|| name.clone(), |c| c.native.clone());
                if *optional {
                    format!("Option<{path}>")
                } else {
                    path
                }
            }
            Ty::Out(o) => format!(
                "*const {}",
                self.model
                    .outs
                    .get(o)
                    .map_or_else(|| o.clone(), |o| o.native.clone())
            ),
        }
    }

    /// Whether `t` is a record that starts with its size.
    fn is_sized(&self, t: &Ty) -> bool {
        matches!(t, Ty::Record(r) if self.model.records.get(r).is_some_and(|r| r.fields.first().is_some_and(crate::model::Field::is_size)))
    }

    /// The Rust path of a native record.
    pub fn native_record(&self, name: &str) -> String {
        self.model
            .records
            .get(name)
            .map_or_else(|| name.to_owned(), |r| r.native.clone())
    }

    /// An expression converting `e` (a `&W`) to the native value.
    pub fn to_native(&self, t: &Ty, e: &str) -> String {
        let e = &format!("({e})");
        match t {
            Ty::Prim(_) | Ty::Alias(..) => format!("*{e}"),
            Ty::Bool => format!("u32::from(*{e})"),
            Ty::Handle(k) => format!("cx.handle_to_native({}, *{e})?", self.handle_index(k)),
            Ty::Str => format!("soulshale_abi::Str::new({e}.as_str())"),
            Ty::Bytes => format!("soulshale_abi::Bytes::new({e}.as_slice())"),
            Ty::Record(_) => format!("Convert::to_native({e}, cx)?"),
            // Kept for the call like a list of one.
            Ty::Ptr(_) => {
                format!("{{ let v = Convert::to_native({e}, cx)?; cx.items(vec![v]).ptr }}")
            }
            // Kept for the call like a list of one; read back with `rt::slot`.
            Ty::Slot(_) => format!("cx.items_mut(vec![*{e}]).ptr"),
            Ty::List(inner) => {
                if inner.same_repr() {
                    format!("soulshale_abi::Items::new({e}.as_slice())")
                } else {
                    format!(
                        "{{ let v = {}; cx.items(v) }}",
                        self.collect_to_native(inner, e)
                    )
                }
            }
            Ty::ListMut(inner) => {
                if inner.same_repr() {
                    format!("cx.items_mut({e}.clone())")
                } else {
                    format!(
                        "{{ let v = {}; cx.items_mut(v) }}",
                        self.collect_to_native(inner, e)
                    )
                }
            }
            Ty::Out(o) => match self.side {
                Side::Host if o == "ByteSink" => format!("cx.buffer_sink(*{e})"),
                Side::Host => format!("return Err(Fail::unsupported(\"a `{o}` from a guest\"))"),
                Side::Guest => format!("out::{}_kept(cx, *{e})", rust_snake(&kebab(o))),
            },
            Ty::User => format!("*{e} as usize as *mut core::ffi::c_void"),
            Ty::Callback { .. } => {
                "return Err(Fail::unsupported(\"a callback in this direction\"))".to_owned()
            }
        }
    }

    fn collect_to_native(&self, inner: &Ty, e: &str) -> String {
        format!(
            "{e}.iter().map(|v| Ok({})).collect::<Result<Vec<_>, Fail>>()?",
            self.to_native(inner, "v")
        )
    }

    /// An expression converting `e` (a `&N`) to the WIT value.
    pub fn from_native(&self, t: &Ty, e: &str) -> String {
        let e = &format!("({e})");
        match t {
            Ty::Prim(_) | Ty::Alias(..) => format!("*{e}"),
            Ty::Bool => format!("*{e} != 0"),
            Ty::Handle(k) => format!("cx.handle_from_native({}, *{e})", self.handle_index(k)),
            Ty::Str => format!("unsafe {{ rt::string(*{e}) }}"),
            Ty::Bytes => format!("unsafe {{ rt::bytes(*{e}) }}"),
            Ty::Record(_) => format!("Convert::from_native({e}, cx)?"),
            Ty::Ptr(_) => format!("Convert::from_native(unsafe {{ rt::deref(*{e}) }}?, cx)?"),
            Ty::Slot(_) => format!("unsafe {{ rt::slot(*{e}) }}"),
            Ty::List(inner) | Ty::ListMut(inner) => {
                if inner.same_repr() {
                    format!("unsafe {{ rt::slice({e}.ptr, {e}.len) }}.to_vec()")
                } else if self.is_sized(inner) {
                    // Records with a size are `size` bytes apart.
                    format!(
                        "unsafe {{ rt::records({e}.ptr, {e}.len) }}.map(|v| Ok({})).collect::<Result<Vec<_>, Fail>>()?",
                        self.from_native(inner, "v")
                    )
                } else {
                    format!(
                        "unsafe {{ rt::slice({e}.ptr, {e}.len) }}.iter().map(|v| Ok({})).collect::<Result<Vec<_>, Fail>>()?",
                        self.from_native(inner, "v")
                    )
                }
            }
            Ty::Out(o) => match self.side {
                Side::Host => format!("cx.out_slot({}, (*{e}).cast())", self.out_index(o)),
                Side::Guest if o == "ByteSink" => format!("cx.down_sink(*{e})"),
                Side::Guest => "0".to_owned(),
            },
            Ty::User => match self.side {
                Side::Host => "0".to_owned(),
                Side::Guest => format!("*{e} as usize as u64"),
            },
            Ty::Callback { optional, .. } => match (self.side, optional) {
                (Side::Host, _) => "0".to_owned(),
                (Side::Guest, true) => format!("{e}.map_or(0, |f| f as usize as u32)"),
                (Side::Guest, false) => format!("*{e} as usize as u32"),
            },
        }
    }

    /// The `Convert` impl of a record.
    pub fn record_impl(&self, out: &mut String, r: &Record) {
        let w = self.record_path(&r.name);
        let n = &r.native;
        let _ = writeln!(out, "impl Convert for {w} {{\n    type Native = {n};\n");
        self.to_native_fn(out, r);
        self.from_native_fn(out, r);
        self.write_back_fn(out, r);
        self.changed_fn(out, r);
        if self.side == Side::Guest && self.model.event_records.contains(&r.name) {
            self.late_numbers_fns(out, r);
        }
        let _ = writeln!(out, "}}\n");
    }

    /// The numbers of an event the WIT record lacks travel through functions of `event-changes`.
    fn late_numbers_fns(&self, out: &mut String, r: &Record) {
        let late = self.model.late_numbers(&r.name);
        if late.is_empty() {
            return;
        }
        let (mut reads, mut writes) = (String::new(), String::new());
        for (f, p) in late {
            let field = raw_ident(&f.name);
            let function = rust_snake(&crate::wit::event_late(&r.name, &f.name));
            let differ = if p.is_float() {
                format!("a.{field}.to_bits() != b.{field}.to_bits()")
            } else {
                format!("a.{field} != b.{field}")
            };
            let _ = writeln!(
                reads,
                "        n.{field} = w::guest::event_changes::{function}();"
            );
            let _ = writeln!(
                writes,
                "        if {differ} {{ w::guest::event_changes::changed_{function}(b.{field}); }}"
            );
        }
        let n = &r.native;
        let _ = writeln!(
            out,
            "\n    fn read_late(n: &mut {n}) {{\n{reads}    }}\n\n    fn write_late(a: &{n}, b: &{n}) {{\n{writes}    }}"
        );
    }

    fn to_native_fn(&self, out: &mut String, r: &Record) {
        let n = &r.native;
        let _ = writeln!(
            out,
            "    #[allow(unused_variables, clippy::needless_question_mark)]\n    fn to_native(&self, cx: &mut Cx<'_>) -> Result<{n}, Fail> {{"
        );
        if r.has_callbacks() {
            match self.side {
                Side::Guest => {
                    let _ = writeln!(
                        out,
                        "        Err(Fail::unsupported(\"a registration record from the host\"))\n    }}\n"
                    );
                    return;
                }
                Side::Host => self.host_callbacks(out, r),
            }
        }
        let _ = writeln!(out, "        Ok({n} {{");
        for f in &r.fields {
            let name = raw_ident(&f.name);
            let value = if f.is_size() {
                format!("soulshale_abi::size_of::<{n}>()")
            } else if r.has_callbacks() && matches!(f.ty, Ty::Callback { .. } | Ty::User) {
                format!("cb_{name}")
            } else {
                self.to_native(&f.ty, &format!("&self.{}", field(&f.name)))
            };
            let _ = writeln!(out, "            {name}: {value},");
        }
        self.late_fields(out, r);
        let _ = writeln!(out, "        }})\n    }}\n");
    }

    /// The fields of a native record its WIT record lacks: empty, zero or nil. The record keeps
    /// its full size, since the SDK refuses events that are smaller than its own.
    pub fn late_fields(&self, out: &mut String, r: &Record) {
        for f in &r.late {
            let value = match f.ty {
                Ty::Str => "soulshale_abi::Str::EMPTY".to_owned(),
                Ty::Bytes => "soulshale_abi::Bytes::EMPTY".to_owned(),
                Ty::List(_) => "soulshale_abi::Items::EMPTY".to_owned(),
                Ty::ListMut(_) => {
                    "soulshale_abi::ItemsMut { ptr: core::ptr::NonNull::dangling().as_ptr(), len: 0 }"
                        .to_owned()
                }
                // SAFETY of the emitted code: `Model::keep_released` checked `zero_valid`.
                _ => "unsafe { core::mem::zeroed() }".to_owned(),
            };
            let _ = writeln!(out, "            {}: {value},", raw_ident(&f.name));
        }
    }

    /// The host side of a registration record: the callback box and the trampolines.
    fn host_callbacks(&self, out: &mut String, r: &Record) {
        let fns: Vec<&crate::model::Field> = r
            .fields
            .iter()
            .filter(|f| matches!(f.ty, Ty::Callback { .. }))
            .collect();
        for f in &fns {
            if let Ty::Callback {
                optional: false, ..
            } = f.ty
            {
                let _ = writeln!(
                    out,
                    "        if self.{} == 0 {{ return Err(Fail::invalid(\"`{}` is required\")); }}",
                    field(&f.name),
                    f.name
                );
            }
        }
        if r.name == "SubscribeSpec" {
            let _ = writeln!(
                out,
                "        if EXCLUDED_EVENTS.contains(&self.kind) {{ return Err(Fail::unsupported(\"this event kind\")); }}"
            );
        }
        let list: Vec<String> = fns
            .iter()
            .map(|f| format!("self.{}", field(&f.name)))
            .collect();
        let drop = fns
            .iter()
            .position(|f| matches!(&f.ty, Ty::Callback { name, .. } if name == "DropFn"))
            .map_or("None".to_owned(), |i| format!("Some({i})"));
        let user = r
            .fields
            .iter()
            .find(|f| f.ty == Ty::User)
            .map_or("0".to_owned(), |f| format!("self.{}", field(&f.name)));
        let _ = writeln!(
            out,
            "        let cb_user = cx.callback(&[{}], {user}, {drop})?;",
            list.join(", ")
        );
        let module = format!("cb_{}", rust_snake(&kebab(&r.name)));
        for (i, f) in fns.iter().enumerate() {
            let Ty::Callback { name, optional } = &f.ty else {
                continue;
            };
            let target = if name == "DropFn" {
                "rt::drop_callback".to_owned()
            } else {
                format!("{module}::{}", raw_ident(&f.name))
            };
            let value = if name == "DropFn" {
                format!("Some({target} as {})", self.native_callback(name))
            } else if *optional {
                format!(
                    "(self.{} != 0).then_some({target} as {})",
                    field(&f.name),
                    self.native_callback(name)
                )
            } else {
                format!("{target} as {}", self.native_callback(name))
            };
            let _ = i;
            let _ = writeln!(out, "        let cb_{} = {value};", raw_ident(&f.name));
        }
        for f in r.fields.iter().filter(|f| f.ty == Ty::User) {
            let _ = writeln!(out, "        let cb_{} = cb_user;", raw_ident(&f.name));
        }
    }

    fn native_callback(&self, name: &str) -> String {
        self.model
            .callbacks
            .get(name)
            .map_or_else(|| name.to_owned(), |c| c.native.clone())
    }

    #[allow(
        clippy::wrong_self_convention,
        reason = "emits the `from_native` of a record"
    )]
    fn from_native_fn(&self, out: &mut String, r: &Record) {
        let n = &r.native;
        let w = self.record_path(&r.name);
        let _ = writeln!(
            out,
            "    #[allow(unused_variables, clippy::needless_question_mark)]\n    fn from_native(n: &{n}, cx: &mut Cx<'_>) -> Result<Self, Fail> {{\n        Ok({w} {{"
        );
        for f in r.fields.iter().filter(|f| !f.is_size()) {
            let _ = writeln!(
                out,
                "            {}: {},",
                field(&f.name),
                self.from_native(&f.ty, &self.read(r, f))
            );
        }
        let _ = writeln!(out, "        }})\n    }}\n");
    }

    /// The reference to a native field: on the host, addresses only for guests that may read
    /// them.
    pub fn read(&self, r: &Record, f: &crate::model::Field) -> String {
        let name = raw_ident(&f.name);
        if self.side == Side::Host && crate::caps::is_address(&r.name, &f.name) {
            return format!("&cx.address(n.{name})");
        }
        format!("&n.{name}")
    }

    /// Whether a field is written back (plain data a handler may change).
    fn writes_back(r: &Record, f: &crate::model::Field) -> bool {
        !f.is_size() && !(r.name == "EventHeader" && f.name == "kind")
    }

    /// Whether a type is a record that starts with its size.
    fn has_size(&self, t: &Ty) -> bool {
        let Ty::Record(r) = t else { return false };
        let record = self.model.records.get(r);
        record.is_some_and(|r| r.fields.iter().any(crate::model::Field::is_size))
    }

    fn write_back_fn(&self, out: &mut String, r: &Record) {
        let n = &r.native;
        let _ = writeln!(
            out,
            "    #[allow(unused_variables)]\n    fn write_back(&self, n: &mut {n}, cx: &mut Cx<'_>) -> Result<(), Fail> {{"
        );
        for f in r.fields.iter().filter(|f| Self::writes_back(r, f)) {
            let name = raw_ident(&f.name);
            let w = format!("&self.{}", field(&f.name));
            match &f.ty {
                // One with a size keeps it: the size tells the next reader what is there.
                t if t.is_plain(self.model) && !self.has_size(t) => {
                    let _ = writeln!(out, "        n.{name} = {};", self.to_native(t, &w));
                }
                Ty::Record(_) => {
                    let _ = writeln!(out, "        Convert::write_back({w}, &mut n.{name}, cx)?;");
                }
                Ty::ListMut(inner) => {
                    let elem = if inner.is_plain(self.model) {
                        format!("*d = {};", self.to_native(inner, "s"))
                    } else if matches!(**inner, Ty::Record(_)) {
                        "Convert::write_back(s, d, cx)?;".to_owned()
                    } else {
                        continue;
                    };
                    let _ = writeln!(
                        out,
                        "        for (d, s) in unsafe {{ rt::slice_mut(n.{name}.ptr, n.{name}.len) }}.iter_mut().zip(({w}).iter()) {{ {elem} }}"
                    );
                }
                _ => {}
            }
        }
        let _ = writeln!(out, "        Ok(())\n    }}\n");
    }

    fn changed_fn(&self, out: &mut String, r: &Record) {
        let n = &r.native;
        let mut terms = Vec::new();
        for f in r.fields.iter().filter(|f| Self::writes_back(r, f)) {
            let name = raw_ident(&f.name);
            match &f.ty {
                Ty::Prim(p) if p.is_float() => {
                    terms.push(format!("a.{name}.to_bits() != b.{name}.to_bits()"));
                }
                Ty::Prim(_) | Ty::Alias(..) | Ty::Bool | Ty::Handle(_) => {
                    terms.push(format!("a.{name} != b.{name}"));
                }
                Ty::Record(rec) => {
                    terms.push(format!(
                        "<{} as Convert>::changed(&a.{name}, &b.{name})",
                        self.record_path(rec)
                    ));
                }
                _ => {}
            }
        }
        // A list the handler may change is changed in place (`before` shares its elements), so
        // such a record always goes back.
        let lists = r
            .fields
            .iter()
            .any(|f| Self::writes_back(r, f) && matches!(f.ty, Ty::ListMut(_)));
        let body = if lists {
            "true".to_owned()
        } else if terms.is_empty() {
            "false".to_owned()
        } else {
            terms.join("\n            || ")
        };
        let _ = writeln!(
            out,
            "    #[allow(unused_variables)]\n    fn changed(a: &{n}, b: &{n}) -> bool {{\n        {body}\n    }}"
        );
    }

    /// The Rust type of a WIT value as `wit-bindgen` takes it as an import parameter.
    pub fn import_param_ty(&self, t: &Ty) -> String {
        match t {
            Ty::Str => "&str".to_owned(),
            Ty::Bytes => "&[u8]".to_owned(),
            Ty::List(t) | Ty::ListMut(t) => format!("&[{}]", self.wit_ty(t)),
            t if t.is_copy(self.model) => self.wit_ty(t),
            t => format!("&{}", self.wit_ty(t)),
        }
    }
}
