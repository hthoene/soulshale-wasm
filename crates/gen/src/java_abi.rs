//! The canonical ABI in generated Java ([`crate::java`]): the Java type of each WIT type, and
//! the statements that lower a Java value into flat core values or linear memory and lift it
//! back. TeaVM has no binding generator, so the Java SDK carries its own: core imports and
//! exports are `native` methods with `@Import` and static methods with `@Export`, and memory is
//! reached through `org.teavm.interop.Address`. Lowered strings and lists live in the arena of
//! `soulshale.internal.Canon` until the call ends.

use wit_parser::{SizeAlign, Type, TypeDefKind};

use crate::sdk::{Wit, camel, pascal};

/// The package of the generated interface classes.
pub const WIT: &str = "soulshale.wit";
/// The runtime class of the generated code.
pub const CANON: &str = "soulshale.internal.Canon";

/// Java keywords and literals a field may not be named.
const KEYWORDS: &[&str] = &[
    "abstract",
    "assert",
    "boolean",
    "break",
    "byte",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "continue",
    "default",
    "do",
    "double",
    "else",
    "enum",
    "extends",
    "false",
    "final",
    "finally",
    "float",
    "for",
    "goto",
    "if",
    "implements",
    "import",
    "instanceof",
    "int",
    "interface",
    "long",
    "native",
    "new",
    "null",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "short",
    "static",
    "strictfp",
    "super",
    "switch",
    "synchronized",
    "this",
    "throw",
    "throws",
    "transient",
    "true",
    "try",
    "void",
    "volatile",
    "while",
    "record",
    "var",
    "yield",
];

/// The Java name of a field, parameter or function (`lowerCamel`, keywords get a `_`).
pub fn ident(name: &str) -> String {
    let c = camel(name);
    if KEYWORDS.contains(&c.as_str()) {
        format!("{c}_")
    } else {
        c
    }
}

/// A core value type.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flat {
    I32,
    I64,
    F32,
    F64,
}

impl Flat {
    /// Its Java type.
    pub fn java(self) -> &'static str {
        match self {
            Flat::I32 => "int",
            Flat::I64 => "long",
            Flat::F32 => "float",
            Flat::F64 => "double",
        }
    }

    fn zero(self) -> &'static str {
        match self {
            Flat::I32 => "0",
            Flat::I64 => "0L",
            Flat::F32 => "0f",
            Flat::F64 => "0d",
        }
    }
}

/// Generated statements with numbered locals.
#[derive(Default)]
pub struct Code {
    /// The statements.
    pub out: String,
    next: usize,
    depth: usize,
}

impl Code {
    /// A code block at `depth` levels of four spaces.
    pub fn at(depth: usize) -> Code {
        Code {
            depth,
            ..Code::default()
        }
    }

    /// A new local's name.
    pub fn tmp(&mut self) -> String {
        self.next += 1;
        format!("t{}", self.next)
    }

    /// Writes a line at the current depth.
    pub fn line(&mut self, line: &str) {
        for _ in 0..self.depth {
            self.out.push_str("    ");
        }
        self.out.push_str(line);
        self.out.push('\n');
    }

    /// Opens a block (`line` ends with `{`).
    pub fn open(&mut self, line: &str) {
        self.line(line);
        self.depth += 1;
    }

    /// Closes a block with `line` (`}` or `} else {`).
    pub fn close(&mut self, line: &str) {
        self.depth = self.depth.saturating_sub(1);
        self.line(line);
        if line.ends_with('{') {
            self.depth += 1;
        }
    }
}

/// The canonical ABI over the resolved WIT.
pub struct Abi<'a> {
    pub w: &'a Wit,
    sizes: SizeAlign,
}

/// The Java type of a primitive WIT type.
fn prim(t: &Type) -> Option<&'static str> {
    Some(match t {
        Type::Bool => "boolean",
        Type::S8 => "byte",
        Type::S16 => "short",
        Type::U8 | Type::U16 | Type::U32 | Type::S32 | Type::Char => "int",
        Type::U64 | Type::S64 => "long",
        Type::F32 => "float",
        Type::F64 => "double",
        _ => return None,
    })
}

/// The class of a primitive Java type.
fn boxed(java: &str) -> String {
    match java {
        "boolean" => "Boolean",
        "byte" => "Byte",
        "short" => "Short",
        "int" => "Integer",
        "long" => "Long",
        "float" => "Float",
        "double" => "Double",
        other => other,
    }
    .to_owned()
}

/// Reads and writes of a primitive in memory: (`Address` getter, setter, cast to store).
fn access(t: &Type) -> (&'static str, &'static str, &'static str) {
    match t {
        Type::Bool | Type::U8 | Type::S8 => ("getByte", "putByte", "(byte) "),
        Type::U16 | Type::S16 => ("getShort", "putShort", "(short) "),
        Type::U64 | Type::S64 => ("getLong", "putLong", ""),
        Type::F32 => ("getFloat", "putFloat", ""),
        Type::F64 => ("getDouble", "putDouble", ""),
        _ => ("getInt", "putInt", ""),
    }
}

/// The Java value of a primitive read from memory or a flat value (`raw`).
fn from_raw(t: &Type, raw: &str) -> String {
    match t {
        Type::Bool => format!("({raw} != 0)"),
        Type::U8 => format!("({raw} & 0xFF)"),
        Type::U16 => format!("({raw} & 0xFFFF)"),
        Type::S8 => format!("((byte) {raw})"),
        Type::S16 => format!("((short) {raw})"),
        _ => raw.to_owned(),
    }
}

/// The flat value of a primitive Java value.
fn to_flat(t: &Type, v: &str) -> String {
    match t {
        Type::Bool => format!("({v} ? 1 : 0)"),
        Type::U8 => format!("({v} & 0xFF)"),
        Type::U16 => format!("({v} & 0xFFFF)"),
        _ => v.to_owned(),
    }
}

/// The value of a primitive to store in memory.
fn to_store(t: &Type, v: &str) -> String {
    match t {
        Type::Bool => format!("(byte) ({v} ? 1 : 0)"),
        _ => format!("{}{v}", access(t).2),
    }
}

impl<'a> Abi<'a> {
    /// The ABI of the resolved WIT.
    ///
    /// # Errors
    /// A type without a size.
    pub fn new(w: &'a Wit) -> Result<Abi<'a>, String> {
        let mut sizes = SizeAlign::default();
        sizes.fill(&w.resolve).map_err(|e| format!("{e:#}"))?;
        Ok(Abi { w, sizes })
    }

    /// A type's size in memory.
    pub fn size(&self, t: &Type) -> usize {
        self.sizes.size(t).size_wasm32()
    }

    /// A type's alignment in memory.
    pub fn align(&self, t: &Type) -> usize {
        self.sizes.align(t).align_wasm32()
    }

    /// The offsets of values of `types` laid out one after another.
    pub fn offsets(&self, types: &[Type]) -> Vec<usize> {
        self.sizes
            .field_offsets(types)
            .into_iter()
            .map(|(o, _)| o.size_wasm32())
            .collect()
    }

    /// The size and alignment of values of `types` laid out one after another.
    pub fn record_size(&self, types: &[Type]) -> (usize, usize) {
        let info = self.sizes.record(types);
        (info.size.size_wasm32(), info.align.align_wasm32())
    }

    /// The offset of the payload of an `option` or `result` after its one-byte case.
    pub fn payload(&self, cases: &[Option<&Type>]) -> usize {
        self.sizes
            .payload_offset(wit_parser::Int::U8, cases.iter().copied())
            .size_wasm32()
    }

    /// The kind of a type's definition, behind aliases.
    fn kind(&self, t: &Type) -> Option<&TypeDefKind> {
        match t {
            Type::Id(id) => Some(self.w.kind(*id)),
            _ => None,
        }
    }

    /// The class of a record.
    pub fn class(&self, id: wit_parser::TypeId) -> Result<String, String> {
        let o = self.w.owner(id)?;
        Ok(format!(
            "{WIT}.{}{}.{}",
            pascal(&o.package),
            pascal(&o.interface),
            pascal(&self.w.name(id))
        ))
    }

    /// The Java type of a WIT type (not a `result`).
    ///
    /// # Errors
    /// A type without a Java mapping.
    pub fn ty(&self, t: &Type) -> Result<String, String> {
        if let Some(p) = prim(t) {
            return Ok(p.to_owned());
        }
        if *t == Type::String {
            return Ok("String".to_owned());
        }
        let Type::Id(id) = t else {
            return Err(format!("{t:?} has no Java mapping"));
        };
        Ok(match self.w.kind(*id) {
            TypeDefKind::Record(_) => self.class(*id)?,
            TypeDefKind::List(inner) => self.list_ty(inner)?,
            TypeDefKind::Option(inner) => self.boxed(inner)?,
            TypeDefKind::Tuple(t) if t.types.len() == 2 => format!(
                "soulshale.Tuple2<{}, {}>",
                self.boxed(&t.types[0])?,
                self.boxed(&t.types[1])?
            ),
            TypeDefKind::Type(inner) => self.ty(inner)?,
            other => return Err(format!("{other:?} has no Java mapping")),
        })
    }

    /// The Java type of `list<inner>`.
    fn list_ty(&self, inner: &Type) -> Result<String, String> {
        if *inner == Type::U8 {
            return Ok("byte[]".to_owned());
        }
        Ok(match prim(inner) {
            Some(p) => format!("{p}[]"),
            None => format!("java.util.List<{}>", self.boxed(inner)?),
        })
    }

    /// The Java type of a value that may be null.
    pub fn boxed(&self, t: &Type) -> Result<String, String> {
        Ok(boxed(&self.ty(t)?))
    }

    /// The core values a type flattens to.
    ///
    /// # Errors
    /// A type without a Java mapping.
    pub fn flat(&self, t: &Type) -> Result<Vec<Flat>, String> {
        Ok(match t {
            Type::U64 | Type::S64 => vec![Flat::I64],
            Type::F32 => vec![Flat::F32],
            Type::F64 => vec![Flat::F64],
            Type::String => vec![Flat::I32, Flat::I32],
            Type::Id(_) => match self.kind(t) {
                Some(TypeDefKind::Record(r)) => {
                    let mut out = Vec::new();
                    for f in &r.fields {
                        out.extend(self.flat(&f.ty)?);
                    }
                    out
                }
                Some(TypeDefKind::List(_)) => vec![Flat::I32, Flat::I32],
                Some(TypeDefKind::Option(inner)) => {
                    let mut out = vec![Flat::I32];
                    out.extend(self.flat(inner)?);
                    out
                }
                Some(TypeDefKind::Tuple(tuple)) => {
                    let mut out = Vec::new();
                    for t in &tuple.types {
                        out.extend(self.flat(t)?);
                    }
                    out
                }
                Some(TypeDefKind::Result(r)) => {
                    let ok = r.ok.as_ref().map(|t| self.flat(t)).transpose()?;
                    let err = r.err.as_ref().map(|t| self.flat(t)).transpose()?;
                    let (ok, err) = (ok.unwrap_or_default(), err.unwrap_or_default());
                    let mut out = vec![Flat::I32];
                    for i in 0..ok.len().max(err.len()) {
                        out.push(join(ok.get(i).copied(), err.get(i).copied()));
                    }
                    out
                }
                Some(TypeDefKind::Type(inner)) => self.flat(inner)?,
                other => return Err(format!("{other:?} has no Java mapping")),
            },
            _ => vec![Flat::I32],
        })
    }

    /// Lowers the Java value `v` (evaluated more than once: a local or a field) into flat
    /// values; answers their expressions, each evaluated once.
    ///
    /// # Errors
    /// A type without a Java mapping.
    pub fn lower_flat(&self, t: &Type, v: &str, c: &mut Code) -> Result<Vec<String>, String> {
        if prim(t).is_some() {
            return Ok(vec![to_flat(t, v)]);
        }
        if *t == Type::String {
            let (p, n) = (c.tmp(), c.tmp());
            c.line(&format!("int {p} = {CANON}.string({v});"));
            c.line(&format!("int {n} = {CANON}.length;"));
            return Ok(vec![p, n]);
        }
        match self.kind(t) {
            Some(TypeDefKind::Record(r)) => {
                let mut out = Vec::new();
                for f in &r.fields {
                    out.extend(self.lower_flat(&f.ty, &format!("{v}.{}", ident(&f.name)), c)?);
                }
                Ok(out)
            }
            Some(TypeDefKind::List(inner)) => {
                let p = self.lower_list(inner, v, c)?;
                let n = c.tmp();
                c.line(&format!("int {n} = {CANON}.length;"));
                Ok(vec![p, n])
            }
            Some(TypeDefKind::Option(inner)) => {
                let o = c.tmp();
                c.line(&format!("{} {o} = {v};", self.boxed(inner)?));
                let flats = self.flat(inner)?;
                let mut names = Vec::new();
                for f in &flats {
                    let n = c.tmp();
                    c.line(&format!("{} {n} = {};", f.java(), f.zero()));
                    names.push(n);
                }
                c.open(&format!("if ({o} != null) {{"));
                let exprs = self.lower_flat(inner, &o, c)?;
                for (n, e) in names.iter().zip(exprs) {
                    c.line(&format!("{n} = {e};"));
                }
                c.close("}");
                let mut out = vec![format!("({o} == null ? 0 : 1)")];
                out.extend(names);
                Ok(out)
            }
            Some(TypeDefKind::Type(inner)) => self.lower_flat(inner, v, c),
            other => Err(format!("lowering {other:?} into flat values")),
        }
    }

    /// Stores a list in the arena; answers the local of its address (its length is in
    /// `Canon.length` right after).
    fn lower_list(&self, inner: &Type, v: &str, c: &mut Code) -> Result<String, String> {
        let p = c.tmp();
        if matches!(inner, Type::U8 | Type::S8) {
            c.line(&format!("int {p} = {CANON}.bytes({v});"));
            return Ok(p);
        }
        let (size, align) = (self.size(inner), self.align(inner));
        let list = c.tmp();
        let n = c.tmp();
        c.line(&format!("{} {list} = {v};", self.list_ty(inner)?));
        let count = if prim(inner).is_some() {
            format!("{list} == null ? 0 : {list}.length")
        } else {
            format!("{list} == null ? 0 : {list}.size()")
        };
        c.line(&format!("int {n} = {count};"));
        c.line(&format!("int {p} = {CANON}.alloc({n} * {size}, {align});"));
        let i = c.tmp();
        c.open(&format!("for (int {i} = 0; {i} < {n}; {i}++) {{"));
        let item = c.tmp();
        let get = if prim(inner).is_some() {
            format!("{list}[{i}]")
        } else {
            format!("{list}.get({i})")
        };
        c.line(&format!("{} {item} = {get};", self.ty(inner)?));
        self.store(inner, &item, &format!("{p} + {i} * {size}"), c)?;
        c.close("}");
        c.line(&format!("{CANON}.length = {n};"));
        Ok(p)
    }

    /// Stores the Java value `v` at the address `at`.
    ///
    /// # Errors
    /// A type without a Java mapping.
    pub fn store(&self, t: &Type, v: &str, at: &str, c: &mut Code) -> Result<(), String> {
        let a = c.tmp();
        c.line(&format!("int {a} = {at};"));
        if prim(t).is_some() {
            c.line(&format!(
                "org.teavm.interop.Address.fromInt({a}).{}({});",
                access(t).1,
                to_store(t, v)
            ));
            return Ok(());
        }
        if *t == Type::String {
            let p = c.tmp();
            c.line(&format!("int {p} = {CANON}.string({v});"));
            put_pair(c, &a, &p);
            return Ok(());
        }
        match self.kind(t) {
            Some(TypeDefKind::Record(r)) => {
                let types: Vec<Type> = r.fields.iter().map(|f| f.ty).collect();
                for (f, off) in r.fields.iter().zip(self.offsets(&types)) {
                    let field = format!("{v}.{}", ident(&f.name));
                    self.store(&f.ty, &field, &format!("{a} + {off}"), c)?;
                }
                Ok(())
            }
            Some(TypeDefKind::List(inner)) => {
                let p = self.lower_list(inner, v, c)?;
                put_pair(c, &a, &p);
                Ok(())
            }
            Some(TypeDefKind::Option(inner)) => {
                let o = c.tmp();
                c.line(&format!("{} {o} = {v};", self.boxed(inner)?));
                c.open(&format!("if ({o} == null) {{"));
                c.line(&format!(
                    "org.teavm.interop.Address.fromInt({a}).putByte((byte) 0);"
                ));
                c.close("} else {");
                c.line(&format!(
                    "org.teavm.interop.Address.fromInt({a}).putByte((byte) 1);"
                ));
                let off = self.payload(&[None, Some(inner)]);
                self.store(inner, &o, &format!("{a} + {off}"), c)?;
                c.close("}");
                Ok(())
            }
            Some(TypeDefKind::Tuple(tuple)) => {
                let names = ["first", "second"];
                for ((t, off), name) in tuple
                    .types
                    .iter()
                    .zip(self.offsets(&tuple.types))
                    .zip(names)
                {
                    self.store(t, &format!("{v}.{name}"), &format!("{a} + {off}"), c)?;
                }
                Ok(())
            }
            Some(TypeDefKind::Type(inner)) => self.store(inner, v, &a, c),
            other => Err(format!("storing {other:?}")),
        }
    }

    /// Loads a value from the address `at`; answers its expression.
    ///
    /// # Errors
    /// A type without a Java mapping.
    pub fn load(&self, t: &Type, at: &str, c: &mut Code) -> Result<String, String> {
        let a = c.tmp();
        c.line(&format!("int {a} = {at};"));
        if prim(t).is_some() {
            return Ok(from_raw(
                t,
                &format!("org.teavm.interop.Address.fromInt({a}).{}()", access(t).0),
            ));
        }
        let (p, n) = (
            format!("org.teavm.interop.Address.fromInt({a}).getInt()"),
            format!("org.teavm.interop.Address.fromInt({a} + 4).getInt()"),
        );
        if *t == Type::String {
            return Ok(format!("{CANON}.liftString({p}, {n})"));
        }
        match self.kind(t) {
            Some(TypeDefKind::Record(r)) => {
                let types: Vec<Type> = r.fields.iter().map(|f| f.ty).collect();
                let mut args = Vec::new();
                for (f, off) in r.fields.iter().zip(self.offsets(&types)) {
                    let e = self.load(&f.ty, &format!("{a} + {off}"), c)?;
                    let v = c.tmp();
                    c.line(&format!("{} {v} = {e};", self.ty(&f.ty)?));
                    args.push(v);
                }
                Ok(format!("new {}({})", self.ty(t)?, args.join(", ")))
            }
            Some(TypeDefKind::List(inner)) => self.lift_list(inner, &p, &n, c),
            Some(TypeDefKind::Option(inner)) => {
                let o = c.tmp();
                c.line(&format!("{} {o} = null;", self.boxed(inner)?));
                c.open(&format!(
                    "if (org.teavm.interop.Address.fromInt({a}).getByte() != 0) {{"
                ));
                let off = self.payload(&[None, Some(inner)]);
                let e = self.load(inner, &format!("{a} + {off}"), c)?;
                c.line(&format!("{o} = {e};"));
                c.close("}");
                Ok(o)
            }
            Some(TypeDefKind::Tuple(tuple)) if tuple.types.len() == 2 => {
                let mut parts = Vec::new();
                for (t, off) in tuple.types.iter().zip(self.offsets(&tuple.types)) {
                    let e = self.load(t, &format!("{a} + {off}"), c)?;
                    let v = c.tmp();
                    c.line(&format!("{} {v} = {e};", self.boxed(t)?));
                    parts.push(v);
                }
                Ok(format!("new {}({})", self.ty(t)?, parts.join(", ")))
            }
            Some(TypeDefKind::Type(inner)) => self.load(inner, &a, c),
            other => Err(format!("loading {other:?}")),
        }
    }

    /// Lifts a list at the address `p` with `n` elements.
    fn lift_list(&self, inner: &Type, p: &str, n: &str, c: &mut Code) -> Result<String, String> {
        if matches!(inner, Type::U8 | Type::S8) {
            return Ok(format!("{CANON}.liftBytes({p}, {n})"));
        }
        let (ptr, count) = (c.tmp(), c.tmp());
        c.line(&format!("int {ptr} = {p};"));
        c.line(&format!("int {count} = {CANON}.count({n});"));
        let list = c.tmp();
        let size = self.size(inner);
        let i = c.tmp();
        if let Some(java) = prim(inner) {
            c.line(&format!("{java}[] {list} = new {java}[{count}];"));
            c.open(&format!("for (int {i} = 0; {i} < {count}; {i}++) {{"));
            let e = self.load(inner, &format!("{ptr} + {i} * {size}"), c)?;
            c.line(&format!("{list}[{i}] = {e};"));
        } else {
            let item = self.boxed(inner)?;
            c.line(&format!(
                "java.util.ArrayList<{item}> {list} = new java.util.ArrayList<>({count});"
            ));
            c.open(&format!("for (int {i} = 0; {i} < {count}; {i}++) {{"));
            let e = self.load(inner, &format!("{ptr} + {i} * {size}"), c)?;
            c.line(&format!("{list}.add({e});"));
        }
        c.close("}");
        Ok(list)
    }

    /// Lifts a value from flat values (the names `flats` yields); answers its expression.
    ///
    /// # Errors
    /// A type without a Java mapping, or too few flat values.
    pub fn lift_flat(
        &self,
        t: &Type,
        flats: &mut dyn Iterator<Item = String>,
        c: &mut Code,
    ) -> Result<String, String> {
        let mut next = || flats.next().ok_or("too few flat values".to_owned());
        if prim(t).is_some() {
            return Ok(from_raw(t, &next()?));
        }
        if *t == Type::String {
            let (p, n) = (next()?, next()?);
            return Ok(format!("{CANON}.liftString({p}, {n})"));
        }
        match self.kind(t) {
            Some(TypeDefKind::Record(r)) => {
                let mut args = Vec::new();
                for f in &r.fields {
                    let e = self.lift_flat(&f.ty, flats, c)?;
                    let v = c.tmp();
                    c.line(&format!("{} {v} = {e};", self.ty(&f.ty)?));
                    args.push(v);
                }
                Ok(format!("new {}({})", self.ty(t)?, args.join(", ")))
            }
            Some(TypeDefKind::List(inner)) => {
                let (p, n) = (next()?, next()?);
                self.lift_list(inner, &p, &n, c)
            }
            Some(TypeDefKind::Option(inner)) => {
                let d = next()?;
                let o = c.tmp();
                c.line(&format!("{} {o} = null;", self.boxed(inner)?));
                c.open(&format!("if ({d} != 0) {{"));
                let e = self.lift_flat(inner, flats, c)?;
                c.line(&format!("{o} = {e};"));
                c.close("}");
                Ok(o)
            }
            Some(TypeDefKind::Type(inner)) => self.lift_flat(inner, flats, c),
            other => Err(format!("lifting {other:?} from flat values")),
        }
    }

    /// The Java expression of a zero value of `t` (what a failed callback answers).
    pub fn zero(&self, t: &Type) -> Result<String, String> {
        Ok(match prim(t) {
            Some("boolean") => "false".to_owned(),
            Some("byte") => "(byte) 0".to_owned(),
            Some("short") => "(short) 0".to_owned(),
            Some("long") => "0L".to_owned(),
            Some("float") => "0f".to_owned(),
            Some("double") => "0d".to_owned(),
            Some(_) => "0".to_owned(),
            None => match self.kind(t) {
                Some(TypeDefKind::Record(_)) => format!("new {}()", self.ty(t)?),
                _ => "null".to_owned(),
            },
        })
    }
}

/// Writes a pointer and the length in `Canon.length` at `a`.
fn put_pair(c: &mut Code, a: &str, p: &str) {
    c.line(&format!(
        "org.teavm.interop.Address.fromInt({a}).putInt({p});"
    ));
    c.line(&format!(
        "org.teavm.interop.Address.fromInt({a} + 4).putInt({CANON}.length);"
    ));
}

/// The joined core type of two cases.
fn join(a: Option<Flat>, b: Option<Flat>) -> Flat {
    match (a, b) {
        (Some(x), None) | (None, Some(x)) => x,
        (Some(x), Some(y)) if x == y => x,
        (Some(Flat::I32 | Flat::F32), Some(Flat::I32 | Flat::F32)) => Flat::I32,
        _ => Flat::I64,
    }
}
