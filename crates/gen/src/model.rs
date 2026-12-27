//! The plugin ABI as the generators see it: every interface function, record, callback type
//! and out record that WebAssembly guests reach, with their types parsed from the ABI's
//! definition (`soulshale_abi::UNITS` and the
//! metadata tables of `soulshale_abi::meta`).
//!
//! A type the mapping rules do not know fails [`Model::build`], and so does a function that
//! passes native pointers (`Ptr`) without an entry in [`EXCLUDED`]: nothing gets through
//! silently.

use std::collections::{BTreeMap, BTreeSet};

use soulshale_abi::layout::{Abi, FieldLayout, StructLayout, TypeLayout, normalize};
use soulshale_abi::{self as abi, meta};

/// Functions guests do not get, with the reason (`*`: every function of the interface).
pub const EXCLUDED: &[(&str, &str, &str)] = &[
    (
        "soulshale.commands",
        "open_sender",
        "the server refuses a plugin in a sandbox programs that run commands",
    ),
    (
        "soulshale.commands",
        "close_sender",
        "the server refuses a plugin in a sandbox programs that run commands",
    ),
    (
        "soulshale.commands",
        "sender_has_permission",
        "no command of a guest is run by a program",
    ),
    (
        "soulshale.commands",
        "answer",
        "the sender a guest gets does not name the answer",
    ),
    (
        "soulshale.commands",
        "hold_answer",
        "the sender a guest gets does not name the answer",
    ),
    (
        "soulshale.commands",
        "release_answer",
        "the sender a guest gets does not name the answer",
    ),
    (
        "soulshale.lifecycle",
        "set_plugin_enabled",
        "the server refuses it a plugin in a sandbox",
    ),
    (
        "soulshale.lifecycle",
        "load_plugin",
        "the server refuses it a plugin in a sandbox",
    ),
    (
        "soulshale.lifecycle",
        "provide_service",
        "services pass native tables (Ptr), which mean nothing inside a sandbox",
    ),
    (
        "soulshale.lifecycle",
        "withdraw_service",
        "services pass native tables (Ptr), which mean nothing inside a sandbox",
    ),
    (
        "soulshale.lifecycle",
        "find_service",
        "services pass native tables (Ptr), which mean nothing inside a sandbox",
    ),
    (
        "soulshale.interop",
        "no_wait",
        "for a plugin's own thread that a callback of it waits for: guests have no threads of their own",
    ),
    (
        "soulshale.slots",
        "generator",
        "world generation providers pass instances and chunk buffers of the native heap",
    ),
    (
        "soulshale.slots",
        "generator_ids",
        "for a generator the plugin registered, which a guest cannot",
    ),
    (
        "soulshale.slots",
        "populator",
        "world generation providers pass instances and chunk buffers of the native heap",
    ),
    (
        "soulshale.slots",
        "permissions",
        "the permission provider passes native data (Ptr) and is called from every thread",
    ),
    (
        "soulshale.slots",
        "permissions_with_location",
        "the permission provider passes native data (Ptr) and is called from every thread",
    ),
    (
        "soulshale.worldgen",
        "transform",
        "transformers run on world generation threads, which a guest's lock must not wait on",
    ),
    (
        "soulshale.scheduler",
        "thread_ctx",
        "a context for a plugin's own thread: guests have no threads of their own",
    ),
    (
        "soulshale.data",
        "check_packs",
        "the caller waits for minutes, and the server for the guest: `begin_check_packs` tells the end later",
    ),
    (
        "soulshale.data",
        "defer_data_pack",
        "for a layer that writes packs into the world's folder: guests register theirs with `data_pack_dir`",
    ),
    (
        "soulshale.hosting",
        "*",
        "for plugins that host plugins: guests do not host plugins",
    ),
];

/// Event kinds guests cannot subscribe to, with the reason.
pub const EXCLUDED_EVENTS: &[(u32, &str)] = &[(
    abi::events::event::STRUCTURE_GENERATE,
    "runs on world generation threads, which a guest's lock must not wait on",
)];

/// Fields the ABI added to a released record that guests get no other way either, with the
/// reason. Every other one is reachable ([`crate::later`]), or [`Model::build`] fails.
pub const EXCLUDED_FIELDS: &[(&str, &str, &str)] = &[
    ("PhysicsBatchEvent", "reserved", "it holds nothing"),
    (
        "PhysicsBatchEvent",
        "own",
        "a place in the server's memory; the layer takes BATCH_OWN from guests, so it is null",
    ),
    (
        "CallRequest",
        "flags",
        "its only flag is for threads of a plugin's own, which guests do not have",
    ),
    (
        "Sender",
        "answer",
        "guests do not get the functions that answer a remote console",
    ),
    (
        "ServerCommandEvent",
        "answer",
        "guests do not get the functions that answer a remote console",
    ),
    (
        "UnknownCommandEvent",
        "answer",
        "guests do not get the functions that answer a remote console",
    ),
];

/// A primitive type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Prim {
    U8,
    U16,
    U32,
    U64,
    I32,
    I64,
    F32,
    F64,
}

impl Prim {
    fn parse(s: &str) -> Option<Prim> {
        Some(match s {
            "u8" => Prim::U8,
            "u16" => Prim::U16,
            "u32" => Prim::U32,
            "u64" => Prim::U64,
            "i32" => Prim::I32,
            "i64" => Prim::I64,
            "f32" => Prim::F32,
            "f64" => Prim::F64,
            _ => return None,
        })
    }

    /// The Rust name.
    pub fn rust(self) -> &'static str {
        match self {
            Prim::U8 => "u8",
            Prim::U16 => "u16",
            Prim::U32 => "u32",
            Prim::U64 => "u64",
            Prim::I32 => "i32",
            Prim::I64 => "i64",
            Prim::F32 => "f32",
            Prim::F64 => "f64",
        }
    }

    /// The WIT name.
    pub fn wit(self) -> &'static str {
        match self {
            Prim::U8 => "u8",
            Prim::U16 => "u16",
            Prim::U32 => "u32",
            Prim::U64 => "u64",
            Prim::I32 => "s32",
            Prim::I64 => "s64",
            Prim::F32 => "f32",
            Prim::F64 => "f64",
        }
    }

    /// Whether it is a float (compared by its bits).
    pub fn is_float(self) -> bool {
        matches!(self, Prim::F32 | Prim::F64)
    }
}

/// A type of a value that crosses the boundary.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ty {
    /// A primitive.
    Prim(Prim),
    /// `Bool` (a `u32` natively, `bool` in WIT).
    Bool,
    /// A named alias of a primitive (`Key`, `BlockState`, `PluginId`).
    Alias(String, Prim),
    /// A handle of a [`meta::HandleKind`]: a `u64` the layer translates per guest.
    Handle(&'static str),
    /// `Str`: a string.
    Str,
    /// `Bytes`: bytes.
    Bytes,
    /// A record.
    Record(String),
    /// `Items<T>`: elements the caller passes.
    List(Box<Ty>),
    /// `ItemsMut<T>`: room for elements the callee fills (or changes).
    ListMut(Box<Ty>),
    /// A callback of a function type (a guest function index in WIT, 0 for none).
    Callback {
        /// The function type, e.g. `TaskFn`.
        name: String,
        /// `Option<TaskFn>`.
        optional: bool,
    },
    /// `*mut c_void`: the user data passed to a record's callbacks.
    User,
    /// `*const TextOut` and the other out records: a slot valid during a callback.
    Out(String),
    /// `*const T` of a record `T` the reader only reads (a command's sender): the record itself
    /// in WIT.
    Ptr(String),
    /// `*mut T` of a primitive in a record a callback reads: a value the callback may set
    /// (`SuggestRequest::start`); its value in WIT, and the callback returns it.
    Slot(Prim),
}

impl Ty {
    /// Whether the value is plain data a handler may change in place (no strings, lists,
    /// pointers or callbacks, also not inside a record).
    pub fn is_plain(&self, model: &Model) -> bool {
        match self {
            Ty::Prim(_) | Ty::Bool | Ty::Alias(..) | Ty::Handle(_) => true,
            Ty::Record(r) => model.records.get(r).is_some_and(|r| {
                r.fields
                    .iter()
                    .filter(|f| !f.is_size())
                    .all(|f| f.ty.is_plain(model))
            }),
            _ => false,
        }
    }

    /// Whether the WIT value has no strings or lists (`wit-bindgen` passes it by value).
    pub fn is_copy(&self, model: &Model) -> bool {
        match self {
            Ty::Str | Ty::Bytes | Ty::List(_) | Ty::ListMut(_) => false,
            Ty::Record(r) | Ty::Ptr(r) => model
                .records
                .get(r)
                .is_some_and(|r| r.fields.iter().all(|f| f.ty.is_copy(model))),
            _ => true,
        }
    }

    /// Whether all zero bits are a native value of the type (so a list of it the callee fills
    /// can start zeroed): numbers, handles, empty strings and bytes, records of these.
    pub fn zero_valid(&self, model: &Model) -> bool {
        match self {
            Ty::Prim(_) | Ty::Bool | Ty::Alias(..) | Ty::Handle(_) | Ty::Str | Ty::Bytes => true,
            Ty::Record(r) => model
                .records
                .get(r)
                .is_some_and(|r| r.fields.iter().all(|f| f.ty.zero_valid(model))),
            _ => false,
        }
    }

    /// Whether the WIT value and the native value have the same representation (so a list of
    /// it is passed as it is).
    pub fn same_repr(&self) -> bool {
        matches!(self, Ty::Prim(_) | Ty::Alias(..))
    }

    /// Whether the value holds a handle (also in a list or record).
    pub fn has_handle(&self, model: &Model) -> bool {
        match self {
            Ty::Handle(_) => true,
            Ty::List(t) | Ty::ListMut(t) => t.has_handle(model),
            Ty::Record(r) | Ty::Ptr(r) => model
                .records
                .get(r)
                .is_some_and(|r| r.fields.iter().any(|f| f.ty.has_handle(model))),
            _ => false,
        }
    }

    /// The records this type names, directly or as list elements.
    pub(crate) fn records(&self, out: &mut Vec<String>) {
        match self {
            Ty::Record(r) | Ty::Ptr(r) => out.push(r.clone()),
            Ty::List(t) | Ty::ListMut(t) => t.records(out),
            _ => {}
        }
    }
}

/// A field of a record.
#[derive(Clone, Debug)]
pub struct Field {
    /// Its name in the ABI.
    pub name: String,
    /// Its type.
    pub ty: Ty,
    /// Its documentation.
    pub docs: &'static [&'static str],
}

impl Field {
    /// The `size` field that opens size-prefixed records (set by the side that writes the
    /// record, not part of WIT).
    pub fn is_size(&self) -> bool {
        self.name == "size" && self.ty == Ty::Prim(Prim::U32)
    }
}

/// A record.
#[derive(Clone, Debug)]
pub struct Record {
    /// Its name in the ABI, e.g. `MenuSpec`.
    pub name: String,
    /// The unit that declares it: an area such as `inventories`, or `core`.
    pub unit: String,
    /// The Rust path of the native type.
    pub native: String,
    /// Its documentation.
    pub docs: &'static [&'static str],
    /// Its fields.
    pub fields: Vec<Field>,
    /// Fields the ABI added after guests were built against the record: only in the native type
    /// ([`crate::released`]); guests read them with the functions of [`crate::later`].
    pub late: Vec<Field>,
    /// Whether it opens with its size.
    pub sized: bool,
}

impl Record {
    /// Whether it carries callbacks (a registration record such as `TaskSpec`).
    pub fn has_callbacks(&self) -> bool {
        self.fields
            .iter()
            .any(|f| matches!(f.ty, Ty::Callback { .. }))
    }

    /// The fields the ABI added after the record was released, without [`EXCLUDED_FIELDS`].
    pub fn later(&self) -> impl Iterator<Item = &Field> {
        self.late.iter().filter(|f| {
            !EXCLUDED_FIELDS
                .iter()
                .any(|(r, name, _)| *r == self.name && *name == f.name)
        })
    }
}

/// How a parameter of a function is passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamKind {
    /// By value (`In<T>` too).
    Value,
    /// `Opt<T>`: a record or nothing.
    Opt,
    /// `InOut<T>`: in, and changed by the callee.
    InOut,
    /// `ItemsMut<T>`: room the callee fills; its length goes in, the elements come back.
    Fill,
    /// A `Ctx` that is not the first parameter: whether to pass the callback's context.
    Ctx,
}

/// A parameter of a function.
#[derive(Clone, Debug)]
pub struct Param {
    /// Its name.
    pub name: String,
    /// How it is passed.
    pub kind: ParamKind,
    /// Its type (the element type for [`ParamKind::Fill`]).
    pub ty: Ty,
    /// Whether the call releases the handle it passes.
    pub consumes: bool,
    /// Whether the native parameter is a pointer to the value (`In<T>`).
    pub pointer: bool,
}

/// Who answers a function, from its owner annotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// `[global]`.
    Global,
    /// `[read(x)]`.
    Read,
    /// `[write(x)]`.
    Write,
    /// `[host]`.
    Host,
}

/// A function of an interface.
#[derive(Clone, Debug)]
pub struct Function {
    /// Its name.
    pub name: String,
    /// Its documentation.
    pub docs: &'static [&'static str],
    /// Its owner.
    pub owner: Owner,
    /// Whether the first parameter is a `Ctx` (else a `PluginId`).
    pub takes_ctx: bool,
    /// The parameters after the first.
    pub params: Vec<Param>,
    /// The result written to `out`.
    pub result: Option<Ty>,
    /// Why guests do not get it.
    pub excluded: Option<&'static str>,
    /// Whether it registers callbacks (a parameter record carries them).
    pub registers: bool,
    /// The native types of the parameters after the first, as the ABI writes them.
    pub native_params: Vec<(String, String)>,
    /// The native result type (the type of `out` is `OutParam<it>`), as the ABI writes it.
    pub native_result: Option<String>,
}

/// An interface.
#[derive(Clone, Debug)]
pub struct Interface {
    /// Its name, e.g. `soulshale.players`.
    pub name: &'static str,
    /// Its area (unit and module name), e.g. `players`.
    pub area: &'static str,
    /// The Rust name of its table, e.g. `Players`.
    pub table: &'static str,
    /// Major version.
    pub major: u16,
    /// Minor version.
    pub minor: u16,
    /// Documentation.
    pub docs: &'static [&'static str],
    /// Its functions in table order.
    pub functions: Vec<Function>,
    /// The unit's constants (documented in WIT).
    pub consts: &'static [soulshale_abi::layout::ConstLayout],
}

impl Interface {
    /// Its functions with the minor each came with, from the `Since 1.<minor>.` its documentation
    /// starts with. A minor appends functions at the end of the table, so one without it came no
    /// earlier than those before it.
    pub fn since(&self) -> impl Iterator<Item = (&Function, u16)> {
        self.functions.iter().scan(0, |newest, f| {
            let docs = f.docs.first().map_or("", |d| d.trim_start());
            let minor = docs
                .strip_prefix("Since ")
                .and_then(|d| {
                    d.split_once('.')?
                        .1
                        .split(|c: char| !c.is_ascii_digit())
                        .next()
                })
                .and_then(|m| m.parse().ok());
            if let Some(minor) = minor {
                *newest = minor;
            }
            Some((f, *newest))
        })
    }

    /// Whether guests get none of its functions.
    pub fn excluded(&self) -> bool {
        self.functions.iter().all(|f| f.excluded.is_some())
    }
}

/// How a parameter of a callback type is passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CbKind {
    /// `ctx: Ctx`: the layer keeps it; not in WIT.
    Ctx,
    /// By value.
    Value,
    /// `*const T`: a record the callee reads.
    In,
    /// `*mut T`: a value the callee may change; returned.
    InOut,
    /// `*mut EventHeader`: an event record of the kind its header names.
    Event,
    /// `*const ListSink<T>`: a list the callee returns.
    Sink,
    /// `*const TextOut` and the other out records: a slot.
    Out,
}

/// A parameter of a callback type.
#[derive(Clone, Debug)]
pub struct CbParam {
    /// Its name.
    pub name: String,
    /// How it is passed.
    pub kind: CbKind,
    /// Its type (the element type for [`CbKind::Sink`], the record for [`CbKind::Out`]).
    pub ty: Ty,
    /// The [`Ty::Slot`] fields of a [`CbKind::In`] record: the callback returns their values.
    pub slots: Vec<(String, Prim)>,
}

impl CbParam {
    /// Whether the host may pass null: a player there is none of. Records are always there.
    pub fn may_lack(&self) -> bool {
        self.kind == CbKind::In && matches!(&self.ty, Ty::Record(r) if r == "Uuid")
    }
}

/// What a callback type returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CbRet {
    /// A `Status`.
    Status,
    /// A `Bool`.
    Bool,
    /// Nothing.
    Unit,
}

/// A callback type (`EventFn`, `TaskFn`, ...): the guest exports one function for it.
#[derive(Clone, Debug)]
pub struct Callback {
    /// Its name.
    pub name: String,
    /// The Rust path of the native function type.
    pub native: String,
    /// Its documentation.
    pub docs: &'static [&'static str],
    /// The parameters after `user`.
    pub params: Vec<CbParam>,
    /// What it returns.
    pub ret: CbRet,
}

/// The failures of callbacks that are regular answers, besides those the callback's own
/// documentation names: `NOT_FOUND` for a player without voice chat, as `audio.state` has it.
const REGULAR: &[(&str, &str)] = &[("AudioStateFn", "NOT_FOUND")];

impl Callback {
    /// The failures the ABI names as answers of the callback (`NOT_FOUND`: no such placeholder),
    /// as Rust paths: nothing is wrong with a guest that answers one.
    pub fn regular(&self) -> Vec<String> {
        let docs = self.docs.join(" ");
        let named = docs
            .split("[`status::")
            .skip(1)
            .filter_map(|rest| rest.split('`').next());
        let more = REGULAR.iter().filter(|(c, _)| *c == self.name);
        let mut out: Vec<String> = named
            .chain(more.map(|(_, s)| *s))
            .filter(|s| *s != "OK")
            .map(|s| format!("soulshale_abi::status::{s}"))
            .collect();
        out.sort();
        out.dedup();
        out
    }
}

/// A function of an out record (`TextOut::set`): the guest imports it with the slot.
#[derive(Clone, Debug)]
pub struct OutFn {
    /// The field, e.g. `set`.
    pub field: String,
    /// Its type's name, e.g. `TextSetFn`.
    pub ty: String,
    /// The parameters after `state`.
    pub params: Vec<CbParam>,
    /// What it returns.
    pub ret: CbRet,
}

/// An out record: a host object a handler writes results through (`TextOut`, `ItemsOut`).
#[derive(Clone, Debug)]
pub struct OutRecord {
    /// Its name.
    pub name: String,
    /// The Rust path of the native type.
    pub native: String,
    /// Its functions.
    pub fns: Vec<OutFn>,
    /// Whether it opens with its size.
    pub sized: bool,
}

/// An event kind.
#[derive(Clone, Debug)]
pub struct EventKind {
    /// Its constant's name, e.g. `PLAYER_JOIN`.
    pub name: String,
    /// The kind.
    pub kind: u32,
    /// Its record.
    pub record: String,
    /// Why guests cannot subscribe to it.
    pub excluded: Option<&'static str>,
    /// Whether its documentation says that it is cancellable.
    pub cancellable: bool,
}

/// Everything guests reach.
#[derive(Debug)]
pub struct Model {
    /// The root's minor version (`soulshale:core`).
    pub core_minor: u16,
    /// The interfaces in the order of `UNITS`.
    pub interfaces: Vec<Interface>,
    /// The records guests reach, by name.
    pub records: BTreeMap<String, Record>,
    /// The callback types guests export, by name.
    pub callbacks: BTreeMap<String, Callback>,
    /// The out records, by name.
    pub outs: BTreeMap<String, OutRecord>,
    /// The event kinds.
    pub events: Vec<EventKind>,
    /// The records of events (also `CustomEvent`), in order of first use.
    pub event_records: Vec<String>,
    /// The aliases of primitives (`Key`, `BlockState`), WIT names them.
    pub aliases: BTreeMap<String, Prim>,
    /// The handle kinds.
    pub handles: Vec<&'static meta::HandleKind>,
    /// The WIT names of records whose kebab name a function also has (`light` →
    /// `light-record`): types and functions share one namespace in WIT.
    pub renamed: BTreeMap<String, String>,
}

/// Every declaration the model is built from.
struct Source {
    types: BTreeMap<String, &'static TypeLayout>,
    type_units: BTreeMap<String, String>,
    structs: BTreeMap<String, (&'static StructLayout, String)>,
}

/// The aliases of primitives that WIT names.
const ALIASES: &[&str] = &["Key", "BlockState", "PluginId"];

impl Source {
    fn new() -> Source {
        let mut source = Source {
            types: BTreeMap::new(),
            type_units: BTreeMap::new(),
            structs: BTreeMap::new(),
        };
        for (unit, layout) in abi::UNITS {
            source.add(unit, layout);
        }
        source
    }

    fn add(&mut self, unit: &str, layout: &'static Abi) {
        for t in layout.types {
            self.types.entry(t.name.to_owned()).or_insert(t);
            self.type_units
                .entry(t.name.to_owned())
                .or_insert_with(|| unit.to_owned());
        }
        for s in layout.structs {
            self.structs
                .entry(s.name.to_owned())
                .or_insert((s, unit.to_owned()));
        }
    }

    fn native_path(unit: &str, name: &str) -> String {
        if unit == "core" {
            format!("soulshale_abi::{name}")
        } else {
            format!("soulshale_abi::{unit}::{name}")
        }
    }
}

/// The argument of a one-argument generic type, e.g. `Items<Str>` with `Items` gives `Str`.
fn generic<'a>(ty: &'a str, name: &str) -> Option<&'a str> {
    ty.strip_prefix(name)?.strip_prefix('<')?.strip_suffix('>')
}

/// Splits `a:A,b:B<C>,` into its parameters.
fn split_params(list: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    let bytes = list.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'<' | b'(' => depth += 1,
            b'>' | b')' => depth -= 1,
            b',' if depth == 0 => {
                push_param(&list[start..i], &mut out);
                start = i + 1;
            }
            _ => {}
        }
    }
    push_param(&list[start..], &mut out);
    out
}

fn push_param(p: &str, out: &mut Vec<(String, String)>) {
    if let Some((name, ty)) = p.split_once(':') {
        out.push((name.to_owned(), ty.to_owned()));
    }
}

/// The parameters (name, type) and the result type of a function type.
type FnType = (Vec<(String, String)>, Option<String>);

/// A function type definition: its parameters and the result type after `->`.
fn fn_type(definition: &str) -> Option<FnType> {
    let d = normalize(definition);
    let rest = d.strip_prefix("unsafeextern\"C\"fn(")?;
    let close = rest.rfind(')')?;
    let params = split_params(&rest[..close]);
    let ret = rest[close + 1..].strip_prefix("->").map(str::to_owned);
    Some((params, ret))
}

/// The handle a site names, if any.
fn site(interface: &str, item: &str, name: &str) -> Option<&'static meta::HandleSite> {
    meta::HANDLE_SITES
        .iter()
        .find(|s| s.interface == interface && s.item == item && s.name == name)
}

/// The builder's state.
struct Builder {
    source: Source,
    records: BTreeMap<String, Record>,
    callbacks: BTreeMap<String, Callback>,
    outs: BTreeMap<String, OutRecord>,
    aliases: BTreeMap<String, Prim>,
    pending: Vec<String>,
}

impl Builder {
    /// Parses a value type; `handle` is the handle kind of its site.
    fn ty(&mut self, ty: &str, handle: Option<&'static str>, at: &str) -> Result<Ty, String> {
        let ty = normalize(ty);
        if let Some(kind) = handle {
            return match ty.as_str() {
                "u64" => Ok(Ty::Handle(kind)),
                "ItemsMut<u64>" => Ok(Ty::ListMut(Box::new(Ty::Handle(kind)))),
                "Items<u64>" => Ok(Ty::List(Box::new(Ty::Handle(kind)))),
                _ => Err(format!("{at}: a handle site of type {ty}")),
            };
        }
        if let Some(p) = Prim::parse(&ty) {
            return Ok(Ty::Prim(p));
        }
        match ty.as_str() {
            "Bool" => return Ok(Ty::Bool),
            "Status" => return Ok(Ty::Prim(Prim::I32)),
            "ItemStack" => return Ok(Ty::Handle("item-stack")),
            "Str" => return Ok(Ty::Str),
            "Bytes" => return Ok(Ty::Bytes),
            "*mutc_void" => return Ok(Ty::User),
            _ => {}
        }
        let place = ty.strip_prefix("*mut").or(ty.strip_prefix("*const"));
        if let Some(p) = place.and_then(Prim::parse) {
            return Ok(Ty::Slot(p));
        }
        if ALIASES.contains(&ty.as_str()) {
            let alias = self
                .source
                .types
                .get(&ty)
                .and_then(|t| Prim::parse(&normalize(t.definition)))
                .ok_or_else(|| format!("{at}: alias {ty} of no primitive"))?;
            self.aliases.insert(ty.clone(), alias);
            return Ok(Ty::Alias(ty, alias));
        }
        if let Some(inner) = generic(&ty, "Items") {
            return Ok(Ty::List(Box::new(self.ty(inner, None, at)?)));
        }
        if let Some(inner) = generic(&ty, "ItemsMut") {
            return Ok(Ty::ListMut(Box::new(self.ty(inner, None, at)?)));
        }
        if let Some(inner) = generic(&ty, "Option") {
            return self.callback_ty(inner, true, at);
        }
        if let Some(inner) = ty.strip_prefix("*const") {
            if !self.is_out_record(inner) && self.source.structs.contains_key(inner) {
                self.record(inner);
                return Ok(Ty::Ptr(inner.to_owned()));
            }
            self.out_record(inner, at)?;
            return Ok(Ty::Out(inner.to_owned()));
        }
        if self.source.structs.contains_key(&ty) {
            self.record(&ty);
            return Ok(Ty::Record(ty));
        }
        if self.source.types.contains_key(&ty) {
            return self.callback_ty(&ty, false, at);
        }
        Err(format!("{at}: no mapping for the type {ty}"))
    }

    fn callback_ty(&mut self, name: &str, optional: bool, at: &str) -> Result<Ty, String> {
        let t = self
            .source
            .types
            .get(name)
            .copied()
            .ok_or_else(|| format!("{at}: unknown type {name}"))?;
        let (params, ret) =
            fn_type(t.definition).ok_or_else(|| format!("{at}: {name} is no function type"))?;
        if params.first().map(|(_, t)| t.as_str()) != Some("*mutc_void") {
            return Err(format!("{at}: callback {name} takes no user data first"));
        }
        if !self.callbacks.contains_key(name) {
            let params = self.cb_params(&params[1..], name)?;
            let ret = cb_ret(ret.as_deref(), name)?;
            let native = Source::native_path(&self.source.type_units[name], name);
            self.callbacks.insert(
                name.to_owned(),
                Callback {
                    name: name.to_owned(),
                    native,
                    docs: t.docs,
                    params,
                    ret,
                },
            );
        }
        Ok(Ty::Callback {
            name: name.to_owned(),
            optional,
        })
    }

    fn cb_params(&mut self, params: &[(String, String)], at: &str) -> Result<Vec<CbParam>, String> {
        let mut out = Vec::new();
        for (name, ty) in params {
            let at = format!("{at}({name})");
            let (kind, ty) = if ty == "Ctx" {
                (CbKind::Ctx, Ty::Bool)
            } else if ty == "*mutEventHeader" {
                (CbKind::Event, Ty::Record("EventHeader".into()))
            } else if let Some(inner) = generic(ty, "*constListSink") {
                (CbKind::Sink, self.ty(inner, None, &at)?)
            } else if let Some(inner) = ty.strip_prefix("*const") {
                if self.is_out_record(inner) {
                    self.out_record(inner, &at)?;
                    (CbKind::Out, Ty::Out(inner.to_owned()))
                } else {
                    (CbKind::In, self.ty(inner, None, &at)?)
                }
            } else if ty == "*mutc_void" {
                (CbKind::Value, Ty::User)
            } else if let Some(inner) = ty.strip_prefix("*mut") {
                (CbKind::InOut, self.ty(inner, None, &at)?)
            } else {
                (CbKind::Value, self.ty(ty, None, &at)?)
            };
            let slots = match (&kind, &ty) {
                (CbKind::In, Ty::Record(r)) => self.slots(r),
                _ => Vec::new(),
            };
            out.push(CbParam {
                name: name.clone(),
                kind,
                ty,
                slots,
            });
        }
        Ok(out)
    }

    /// The `*mut` primitive fields of a record (its [`Ty::Slot`]s).
    fn slots(&self, name: &str) -> Vec<(String, Prim)> {
        self.source
            .structs
            .get(name)
            .map_or_else(Vec::new, |(s, _)| {
                s.fields
                    .iter()
                    .filter_map(|f| {
                        let p = normalize(f.ty).strip_prefix("*mut").and_then(Prim::parse)?;
                        Some((f.name.to_owned(), p))
                    })
                    .collect()
            })
    }

    fn is_out_record(&self, name: &str) -> bool {
        self.source.structs.get(name).is_some_and(|(s, _)| {
            s.fields
                .iter()
                .any(|f| f.name == "state" && normalize(f.ty) == "*mutc_void")
        })
    }

    fn out_record(&mut self, name: &str, at: &str) -> Result<(), String> {
        if self.outs.contains_key(name) {
            return Ok(());
        }
        if !self.is_out_record(name) {
            return Err(format!("{at}: *const {name} is no out record"));
        }
        let (s, unit) = self.source.structs[name].clone();
        let mut fns = Vec::new();
        for f in s.fields {
            if matches!(f.name, "size" | "state") {
                continue;
            }
            let ty = normalize(f.ty);
            let t = self
                .source
                .types
                .get(&ty)
                .copied()
                .ok_or_else(|| format!("{at}: {name}.{} of unknown type {ty}", f.name))?;
            let (params, ret) = fn_type(t.definition)
                .ok_or_else(|| format!("{at}: {name}.{} is no function", f.name))?;
            let params = self.cb_params(&params[1..], &format!("{name}.{}", f.name))?;
            fns.push(OutFn {
                field: f.name.to_owned(),
                ty,
                params,
                ret: cb_ret(ret.as_deref(), name)?,
            });
        }
        self.outs.insert(
            name.to_owned(),
            OutRecord {
                name: name.to_owned(),
                native: Source::native_path(&unit, name),
                fns,
                sized: s.fields.first().is_some_and(|f| f.name == "size"),
            },
        );
        Ok(())
    }

    /// Queues a record for [`Builder::finish_records`].
    fn record(&mut self, name: &str) {
        if !self.records.contains_key(name) && !self.pending.iter().any(|p| p == name) {
            self.pending.push(name.to_owned());
        }
    }

    fn finish_records(&mut self) -> Result<(), String> {
        while let Some(name) = self.pending.pop() {
            if self.records.contains_key(&name) {
                continue;
            }
            let (s, unit) = self.source.structs[&name].clone();
            let interface = interface_of(&unit);
            let mut fields = Vec::new();
            for f in s.fields {
                fields.push(self.field(&interface, s.name, f)?);
            }
            self.records.insert(
                name.clone(),
                Record {
                    native: Source::native_path(&unit, &name),
                    name,
                    sized: fields.first().is_some_and(Field::is_size),
                    unit,
                    docs: s.docs,
                    fields,
                    late: Vec::new(),
                },
            );
        }
        Ok(())
    }

    fn field(&mut self, interface: &str, record: &str, f: &FieldLayout) -> Result<Field, String> {
        let at = format!("{record}.{}", f.name);
        let handle = site(interface, record, f.name).map(|s| s.kind);
        Ok(Field {
            name: f.name.to_owned(),
            ty: self.ty(f.ty, handle, &at)?,
            docs: f.docs,
        })
    }

    fn function(
        &mut self,
        interface: &str,
        f: &soulshale_abi::layout::FunctionLayout,
    ) -> Result<Function, String> {
        let at = format!("{interface}.{}", f.name);
        let excluded = EXCLUDED
            .iter()
            .find(|(i, n, _)| *i == interface && (*n == f.name || *n == "*"))
            .map(|(_, _, why)| *why);
        let owner = match normalize(f.owner).split('(').next() {
            Some("global") => Owner::Global,
            Some("read") => Owner::Read,
            Some("write") => Owner::Write,
            Some("host") => Owner::Host,
            _ => return Err(format!("{at}: unknown owner {}", f.owner)),
        };
        let first = f.params.first().map(|p| normalize(p.ty));
        let takes_ctx = match first.as_deref() {
            Some("Ctx") => true,
            Some("PluginId") => false,
            _ => return Err(format!("{at}: neither a plugin nor a context first")),
        };
        let mut params = Vec::new();
        let mut uses_ptr = false;
        for p in &f.params[1..] {
            let ty = normalize(p.ty);
            if ty == "Ptr" {
                uses_ptr = true;
                continue;
            }
            let at = format!("{at}({})", p.name);
            let handle = site(interface, f.name, p.name);
            let pointer = generic(&ty, "In").is_some();
            let (kind, ty) = if ty == "Ctx" {
                (ParamKind::Ctx, Ty::Bool)
            } else if let Some(inner) = generic(&ty, "In") {
                (ParamKind::Value, self.ty(inner, None, &at)?)
            } else if let Some(inner) = generic(&ty, "Opt") {
                (ParamKind::Opt, self.ty(inner, None, &at)?)
            } else if let Some(inner) = generic(&ty, "InOut") {
                (ParamKind::InOut, self.ty(inner, None, &at)?)
            } else if let Some(inner) = generic(&ty, "ItemsMut") {
                let element = match handle {
                    Some(h) if inner == "u64" => Ty::Handle(h.kind),
                    _ => self.ty(inner, None, &at)?,
                };
                (ParamKind::Fill, element)
            } else {
                (ParamKind::Value, self.ty(&ty, handle.map(|h| h.kind), &at)?)
            };
            let consumes = handle.is_some_and(|h| h.consumes)
                || meta::HANDLE_KINDS
                    .iter()
                    .any(|k| k.release == (interface, f.name) && p.name != "plugin");
            params.push(Param {
                name: p.name.to_owned(),
                kind,
                ty,
                consumes,
                pointer,
            });
        }
        if uses_ptr && excluded.is_none() {
            return Err(format!(
                "{at} passes native pointers (Ptr); add it to EXCLUDED with the reason"
            ));
        }
        let result = match f.result {
            None => None,
            Some(r) => {
                let r = normalize(r);
                let handle = site(interface, f.name, meta::RESULT).map(|s| s.kind);
                Some(if let Some(inner) = generic(&r, "Each") {
                    Ty::List(Box::new(self.ty(inner, None, &at)?))
                } else {
                    self.ty(&r, handle, &at)?
                })
            }
        };
        let registers = params.iter().any(|p| match &p.ty {
            Ty::Record(r) => self
                .source
                .structs
                .get(r)
                .is_some_and(|(s, _)| s.fields.iter().any(|f| self.is_callback_field(f))),
            Ty::Callback { .. } => true,
            _ => false,
        });
        Ok(Function {
            name: f.name.to_owned(),
            docs: f.docs,
            owner,
            takes_ctx,
            params,
            result,
            excluded,
            registers,
            native_params: native_params(f),
            native_result: f.result.map(spaced),
        })
    }

    fn is_callback_field(&self, f: &FieldLayout) -> bool {
        let ty = normalize(f.ty);
        let name = generic(&ty, "Option").unwrap_or(&ty);
        self.source
            .types
            .get(name)
            .is_some_and(|t| fn_type(t.definition).is_some())
    }
}

/// The native parameters of a function after the first.
fn native_params(f: &soulshale_abi::layout::FunctionLayout) -> Vec<(String, String)> {
    f.params
        .iter()
        .skip(1)
        .map(|p| (p.name.to_owned(), spaced(p.ty)))
        .collect()
}

/// A type as Rust source, whitespace collapsed (`* const c_void` stays valid).
fn spaced(ty: &str) -> String {
    ty.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cb_ret(ret: Option<&str>, at: &str) -> Result<CbRet, String> {
    match ret {
        None => Ok(CbRet::Unit),
        Some("Status") => Ok(CbRet::Status),
        Some("Bool") => Ok(CbRet::Bool),
        Some(r) => Err(format!("{at}: callback returns {r}")),
    }
}

/// The interface name of a unit (`players` → `soulshale.players`; `core` has none).
fn interface_of(unit: &str) -> String {
    format!("soulshale.{unit}")
}

impl Model {
    /// Builds the model from the ABI's definition.
    ///
    /// # Errors
    /// A type without a mapping rule, or a function with native pointers that is not
    /// excluded.
    pub fn build() -> Result<Model, String> {
        let mut b = Builder {
            source: Source::new(),
            records: BTreeMap::new(),
            callbacks: BTreeMap::new(),
            outs: BTreeMap::new(),
            aliases: BTreeMap::new(),
            pending: Vec::new(),
        };
        let mut interfaces = Vec::new();
        for (unit, layout) in abi::UNITS {
            for i in layout.interfaces {
                let mut functions = Vec::new();
                for f in i.functions {
                    let excluded = EXCLUDED
                        .iter()
                        .any(|(n, f2, _)| *n == i.name && (*f2 == f.name || *f2 == "*"));
                    let function = if excluded {
                        // Excluded functions keep their place in the table but need no types.
                        Function {
                            name: f.name.to_owned(),
                            docs: f.docs,
                            owner: Owner::Host,
                            takes_ctx: f.params.first().is_some_and(|p| normalize(p.ty) == "Ctx"),
                            params: Vec::new(),
                            result: None,
                            excluded: EXCLUDED
                                .iter()
                                .find(|(n, f2, _)| *n == i.name && (*f2 == f.name || *f2 == "*"))
                                .map(|(_, _, why)| *why),
                            registers: false,
                            native_params: native_params(f),
                            native_result: f.result.map(spaced),
                        }
                    } else {
                        b.function(i.name, f)?
                    };
                    functions.push(function);
                }
                interfaces.push(Interface {
                    name: i.name,
                    area: unit,
                    table: i.table,
                    major: i.major,
                    minor: i.minor,
                    docs: i.docs,
                    functions,
                    consts: layout.consts,
                });
            }
        }
        // Every event record (handlers receive them through `EventFn`).
        let mut events = Vec::new();
        let mut event_records: Vec<String> = Vec::new();
        for r in meta::EVENT_RECORDS {
            let constant = abi::events::LAYOUT
                .consts
                .iter()
                .find(|c| c.name.starts_with("event::") && c.value == i64::from(r.kind));
            let name = constant
                .map(|c| c.name.trim_start_matches("event::").to_owned())
                .unwrap_or_default();
            let docs = constant.map_or(String::new(), |c| c.docs.join(" ").to_lowercase());
            b.record(r.record);
            if !event_records.iter().any(|e| e == r.record) {
                event_records.push(r.record.to_owned());
            }
            events.push(EventKind {
                name,
                kind: r.kind,
                record: r.record.to_owned(),
                excluded: EXCLUDED_EVENTS
                    .iter()
                    .find(|(k, _)| *k == r.kind)
                    .map(|(_, why)| *why),
                cancellable: docs.contains("cancellable") && !docs.contains("not cancellable"),
            });
        }
        b.record("CustomEvent");
        event_records.push("CustomEvent".to_owned());
        b.finish_records()?;
        // Callback parameter records found after the first pass.
        loop {
            let before = b.records.len();
            b.finish_records()?;
            if b.records.len() == before && b.pending.is_empty() {
                break;
            }
        }
        let model = Model {
            core_minor: abi::ABI_MINOR,
            interfaces,
            records: b.records,
            callbacks: b.callbacks,
            outs: b.outs,
            events,
            event_records,
            aliases: b.aliases,
            handles: meta::HANDLE_KINDS.iter().collect(),
            renamed: BTreeMap::new(),
        };
        let mut model = model;
        model.renamed = model.collisions();
        model.keep_released()?;
        crate::later::check(&model)?;
        model.check()?;
        Ok(model)
    }

    /// Keeps the released shapes: fields the ABI added to a listed record leave it, and the
    /// listed event records keep their numbers.
    fn keep_released(&mut self) -> Result<(), String> {
        let released = crate::released::records();
        let names: Vec<String> = self.records.keys().cloned().collect();
        for name in names {
            let wit = self.wit_record(&name);
            let Some(record) = self.records.get_mut(&name) else {
                continue;
            };
            let unit = crate::names::kebab(&record.unit);
            let Some(fields) = released.get(format!("soulshale:{unit}/{wit}").as_str()) else {
                continue;
            };
            let all = std::mem::take(&mut record.fields);
            (record.fields, record.late) = all.into_iter().partition(|f| {
                f.is_size() || fields.contains(&crate::names::kebab(&f.name).as_str())
            });
        }
        // A callback returns the slots of the released record; it sets a later one itself.
        for p in self.callbacks.values_mut().flat_map(|c| &mut c.params) {
            if let Ty::Record(r) = &p.ty
                && let Some(r) = self.records.get(r)
            {
                p.slots
                    .retain(|(name, _)| r.fields.iter().any(|f| f.name == *name));
            }
        }
        // They are left zeroed, lists empty, out records and slots null (`Gen::late_fields`).
        for record in self.records.values() {
            if let Some(f) = record.late.iter().find(|f| {
                !matches!(
                    f.ty,
                    Ty::List(_) | Ty::ListMut(_) | Ty::Out(_) | Ty::Slot(_)
                ) && !f.ty.zero_valid(self)
            }) {
                return Err(format!("{}.{} has no empty value", record.name, f.name));
            }
        }
        let numbers = crate::released::events();
        let mut events = std::mem::take(&mut self.event_records);
        events.sort_by_key(|e| {
            let wit = self.wit_record(e);
            numbers
                .iter()
                .position(|n| *n == wit)
                .unwrap_or(numbers.len())
        });
        self.event_records = events;
        Ok(())
    }

    /// Checks what WIT needs: unique names, no cycle between packages.
    fn check(&self) -> Result<(), String> {
        let deps = self.unit_deps();
        let mut visiting = BTreeSet::new();
        let mut done = BTreeSet::new();
        for unit in deps.keys() {
            visit(unit, &deps, &mut visiting, &mut done)?;
        }
        Ok(())
    }

    /// For each unit, the other units whose records its interface or records name.
    pub fn unit_deps(&self) -> BTreeMap<String, BTreeSet<String>> {
        let mut deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let add = |deps: &mut BTreeMap<String, BTreeSet<String>>, unit: &str, ty: Option<&Ty>| {
            let entry = deps.entry(unit.to_owned()).or_default();
            let mut names = Vec::new();
            if let Some(ty) = ty {
                ty.records(&mut names);
            }
            for n in names {
                if let Some(r) = self.records.get(&n)
                    && r.unit != unit
                {
                    entry.insert(r.unit.clone());
                }
            }
        };
        for r in self.records.values() {
            add(&mut deps, &r.unit, None);
            for f in &r.fields {
                add(&mut deps, &r.unit, Some(&f.ty));
            }
        }
        for i in &self.interfaces {
            add(&mut deps, i.area, None);
            for f in i.functions.iter().filter(|f| f.excluded.is_none()) {
                for p in &f.params {
                    add(&mut deps, i.area, Some(&p.ty));
                }
                add(&mut deps, i.area, f.result.as_ref());
            }
            let lists = crate::later::results(self, i).into_iter().map(|l| l.fields);
            let inputs = crate::later::inputs(self, i).into_iter().map(|l| l.fields);
            for field in lists.chain(inputs).flatten() {
                add(&mut deps, i.area, Some(&field.ty));
            }
        }
        deps
    }

    fn collisions(&self) -> BTreeMap<String, String> {
        let mut functions: BTreeSet<String> = BTreeSet::new();
        for i in &self.interfaces {
            for f in &i.functions {
                functions.insert(crate::names::kebab(&f.name));
            }
        }
        for c in self.callbacks.values() {
            functions.insert(crate::names::kebab(&c.name));
        }
        for o in self.outs.values() {
            for f in &o.fns {
                functions.insert(format!(
                    "{}-{}",
                    crate::names::kebab(&o.name),
                    crate::names::kebab(&f.field)
                ));
            }
        }
        for extra in [
            "log",
            "granted",
            "info",
            "load",
            "enable",
            "disable",
            "save-state",
            "restore-state",
        ] {
            functions.insert(extra.to_owned());
        }
        self.records
            .keys()
            .filter(|r| functions.contains(&crate::names::kebab(r)))
            .map(|r| (r.clone(), format!("{}-record", crate::names::kebab(r))))
            .collect()
    }

    /// The WIT name of a record.
    pub fn wit_record(&self, name: &str) -> String {
        self.renamed
            .get(name)
            .cloned()
            .unwrap_or_else(|| crate::names::kebab(name))
    }

    /// The record of an event kind.
    pub fn event_record(&self, kind: u32) -> Option<&Record> {
        let name = meta::event_record(kind)?;
        self.records.get(name)
    }
}

fn visit(
    unit: &str,
    deps: &BTreeMap<String, BTreeSet<String>>,
    visiting: &mut BTreeSet<String>,
    done: &mut BTreeSet<String>,
) -> Result<(), String> {
    if done.contains(unit) {
        return Ok(());
    }
    if !visiting.insert(unit.to_owned()) {
        return Err(format!(
            "the records of {unit} and another unit name each other"
        ));
    }
    for d in deps.get(unit).into_iter().flatten() {
        visit(d, deps, visiting, done).map_err(|e| format!("{e} (via {unit})"))?;
    }
    visiting.remove(unit);
    done.insert(unit.to_owned());
    Ok(())
}
