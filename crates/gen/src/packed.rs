//! The packed event path: an event record with strings, bytes or lists travels as one byte
//! block (`list<u8>`) instead of a WIT record. That costs one copy into the guest instead of
//! one allocation per string and list on both sides. The host packs the native record field
//! by field; the guest unpacks it straight into its native record, whose strings and bytes
//! point into the block. Records of plain data stay WIT records: they travel in registers.
//!
//! The encoding, in field order and little-endian: scalars as their WIT value (`bool` as one
//! byte, handles as the guest's handle, out slots as their slot), strings and bytes as a `u32`
//! length and the bytes, lists as a `u32` count and the elements, records as their fields.
//! The `size` fields are not sent: the guest sets them.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::model::{Model, Ty};
use crate::names::raw_ident;
use crate::rust::Gen;

/// The words of a block that travels in the parameters (`on-packed-inline`): with the head,
/// the user data and the length, the 16 flat parameters a call passes without memory.
pub const INLINE_WORDS: usize = 13;

/// Whether an event record takes the packed path: it holds strings, bytes or lists, and
/// nothing that cannot be packed (callbacks, user data).
pub fn is_packed(model: &Model, record: &str) -> bool {
    let ty = Ty::Record(record.to_owned());
    allocates(model, &ty) && packable(model, &ty)
}

fn allocates(model: &Model, t: &Ty) -> bool {
    match t {
        Ty::Str | Ty::Bytes | Ty::List(_) | Ty::ListMut(_) => true,
        Ty::Record(r) => model
            .records
            .get(r)
            .is_some_and(|r| r.fields.iter().any(|f| allocates(model, &f.ty))),
        _ => false,
    }
}

fn packable(model: &Model, t: &Ty) -> bool {
    match t {
        Ty::Callback { .. } | Ty::User | Ty::Ptr(_) => false,
        Ty::List(t) | Ty::ListMut(t) => {
            !matches!(**t, Ty::List(_) | Ty::ListMut(_)) && packable(model, t)
        }
        Ty::Record(r) => model
            .records
            .get(r)
            .is_some_and(|r| r.fields.iter().all(|f| packable(model, &f.ty))),
        _ => true,
    }
}

/// The records that need a `Packed` impl: the packed event records and every record in them.
fn reachable(model: &Model) -> BTreeSet<String> {
    fn walk(model: &Model, t: &Ty, out: &mut BTreeSet<String>) {
        match t {
            Ty::Record(r) => {
                if out.insert(r.clone())
                    && let Some(rec) = model.records.get(r)
                {
                    for f in &rec.fields {
                        walk(model, &f.ty, out);
                    }
                }
            }
            Ty::List(t) | Ty::ListMut(t) => walk(model, t, out),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    for r in model.event_records.iter().filter(|r| is_packed(model, r)) {
        walk(model, &Ty::Record(r.clone()), &mut out);
    }
    out
}

/// The host's `Packed` impls: pack a native record into the block.
pub fn host(g: &Gen<'_>, out: &mut String) {
    for name in reachable(g.model) {
        let Some(r) = g.model.records.get(&name) else {
            continue;
        };
        let _ = writeln!(
            out,
            "#[allow(unused_variables, clippy::cast_possible_truncation)]\nimpl rt::Packed for {} {{\n    fn pack(n: &{}, cx: &mut Cx<'_>, buf: &mut Vec<u8>) -> Result<(), Fail> {{",
            g.record_path(&name),
            r.native
        );
        for f in r.fields.iter().filter(|f| !f.is_size()) {
            let _ = writeln!(out, "        {}", put(g, &f.ty, &g.read(r, f)));
        }
        let _ = writeln!(out, "        Ok(())\n    }}\n}}\n");
    }
}

/// The statement that packs `e` (a `&N`).
fn put(g: &Gen<'_>, t: &Ty, e: &str) -> String {
    match t {
        Ty::Str => format!("unsafe {{ rt::put_str(buf, *{e}) }};"),
        Ty::Bytes => format!("unsafe {{ rt::put_bytes(buf, *{e}) }};"),
        Ty::Record(r) => format!("<{} as rt::Packed>::pack({e}, cx, buf)?;", g.record_path(r)),
        // Records with a size are `size` bytes apart.
        Ty::List(inner) if g.is_sized(inner) => format!(
            "{{ let items = unsafe {{ rt::records(({e}).ptr, ({e}).len) }}; rt::put_len(buf, items.len()); for v in items {{ {} }} }}",
            put(g, inner, "v")
        ),
        Ty::List(inner) | Ty::ListMut(inner) => format!(
            "{{ let items = unsafe {{ rt::slice(({e}).ptr, ({e}).len) }}; rt::put_len(buf, items.len()); for v in items {{ {} }} }}",
            put(g, inner, "v")
        ),
        t => format!("rt::put(buf, {});", g.from_native(t, e)),
    }
}

/// The guest's `on-packed-inline`: the block from the words, delivered by its record's number.
pub fn guest_inline(g: &Gen<'_>, out: &mut String) {
    let words: Vec<String> = (0..INLINE_WORDS).map(|i| format!("w{i}")).collect();
    let _ = writeln!(
        out,
        "    #[allow(clippy::too_many_arguments)]\n    fn on_packed_inline(head: u64, user: u64, len: u32, {}) -> i32 {{\n        rt::inline(head, user, len, [{}], |record, callback, user, block| match record {{",
        words
            .iter()
            .map(|w| format!("{w}: u64"))
            .collect::<Vec<_>>()
            .join(", "),
        words.join(", ")
    );
    for (number, r) in g.model.event_records.iter().enumerate() {
        if !is_packed(g.model, r) {
            continue;
        }
        let w = g.record_path(r);
        let arg = if Ty::Record(r.clone()).is_copy(g.model) {
            "*w"
        } else {
            "w"
        };
        let _ = writeln!(
            out,
            "            {number} => rt::event_packed::<{w}>(callback, user, block, |w| w::guest::event_changes::{}({arg})),",
            crate::names::rust_snake(&crate::wit::event_changed(r))
        );
    }
    let _ = writeln!(
        out,
        "            _ => rt::refused(soulshale_abi::status::INVALID_ARGUMENT, \"a packed event record this adapter does not know\"),\n        }})\n    }}\n"
    );
}

/// The guest's `Packed` impls: unpack the block into a native record.
pub fn guest(g: &Gen<'_>, out: &mut String) {
    for name in reachable(g.model) {
        let Some(r) = g.model.records.get(&name) else {
            continue;
        };
        let n = &r.native;
        let _ = writeln!(
            out,
            "#[allow(unused_variables, clippy::needless_question_mark)]\nimpl rt::Packed for {} {{\n    fn unpack(r: &mut rt::Reader<'_>, cx: &mut Cx<'_>) -> Result<{n}, Fail> {{\n        Ok({n} {{",
            g.record_path(&name)
        );
        for f in &r.fields {
            let value = if f.is_size() {
                format!("soulshale_abi::size_of::<{n}>()")
            } else {
                get(g, &f.ty)
            };
            let _ = writeln!(out, "            {}: {value},", raw_ident(&f.name));
        }
        g.late_fields(out, r);
        let _ = writeln!(out, "        }})\n    }}\n}}\n");
    }
}

/// The expression that unpacks a native value of `t`.
fn get(g: &Gen<'_>, t: &Ty) -> String {
    match t {
        Ty::Str => "r.str()?".to_owned(),
        Ty::Bytes => "r.bytes()?".to_owned(),
        Ty::Record(r) => format!("<{} as rt::Packed>::unpack(r, cx)?", g.record_path(r)),
        Ty::List(inner) | Ty::ListMut(inner) => {
            let make = if matches!(t, Ty::List(_)) {
                "items"
            } else {
                "items_mut"
            };
            format!(
                "{{ let count = r.len()?; let mut v = Vec::with_capacity(count); for _ in 0..count {{ v.push({}); }} cx.{make}(v) }}",
                get(g, inner)
            )
        }
        t => format!(
            "{{ let v: {} = r.get()?; {} }}",
            g.wit_ty(t),
            g.to_native(t, "&v")
        ),
    }
}
