//! `soulshale-wasm componentize-java`: turns the core module that TeaVM's WebAssembly GC target
//! writes for a Java plugin into a component of the guest world.
//!
//! TeaVM writes a module for a JavaScript host: it imports its linear memory, two globals and a
//! set of JavaScript helpers (strings, JSO interop, the clock, `Math`). This step makes it a
//! module of its own: the memory is defined and exported, the globals get the values the
//! JavaScript runtime would give them, and every JavaScript import is replaced:
//!
//! - by an exported function of the module named `soulshale-shim.<module>.<name>` (the Java SDK
//!   implements the clock and `Math` this way);
//! - by a fixed stand-in where the runtime needs one (no string builtins, no stack traces);
//! - otherwise by a function that traps (`unavailable <module>.<name>` in a backtrace).
//!
//! Imports from the module `soulshale-teavm` call the module's own export of that name (the
//! SDK reaches TeaVM's allocator so). Imports of WIT interfaces
//! (`<namespace>:<package>/<interface>`) stay. Only the memory, the SDK's `cabi_realloc` and
//! the exports of WIT interfaces stay exported. Then the metadata of the world `plugin` with the
//! WASI interfaces the SDK uses ([`JAVA_WORLD`]) is embedded and the component is made.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use wasm_encoder::reencode::{self, Reencode, RoundtripReencoder};
use wasm_encoder::{
    CodeSection, ConstExpr, DataCountSection, DataSection, ElementSection, EntityType, ExportKind,
    ExportSection, Function, FunctionSection, GlobalSection, GlobalType, ImportSection,
    Instruction, MemorySection, MemoryType, Module, NameMap, NameSection, StartSection,
    TableSection, TagSection, TypeSection, ValType,
};
use wasmparser::{
    CompositeInnerType, ExternalKind, FuncType, Name, NameSectionReader, Parser, Payload, TypeRef,
};

/// The module whose imports call the module's own exports.
const SELF: &str = "soulshale-teavm";
/// The prefix of the exports that stand in for JavaScript imports.
const SHIM: &str = "soulshale-shim.";
/// The largest heap the JavaScript runtime allows (its default `maxSize`).
const MAX_HEAP: i32 = i32::MAX;

/// How a JavaScript import is replaced.
enum Stand {
    /// Calls the function with this (old) index.
    Call(u32),
    /// A stand-in function with this body.
    Body(Body),
}

/// The body of a stand-in.
#[derive(Clone, Copy)]
enum Body {
    /// Returns zero or null for each result.
    Default,
    /// Traps.
    Trap,
}

/// What the first pass learns about the module.
#[derive(Default)]
struct Shape {
    /// The function types by type index (`None` for other types).
    types: Vec<Option<FuncType>>,
    /// The function imports: module, name and type index.
    funcs: Vec<(String, String, u32)>,
    /// The global imports: module and name.
    globals: Vec<(String, String)>,
    /// The imported memory's limits.
    memory: Option<wasmparser::MemoryType>,
    /// The defined functions' type indexes.
    defined: Vec<u32>,
    /// The function exports by name: their index.
    exports: HashMap<String, u32>,
    /// The end of the data segments.
    data_end: u64,
}

fn shape(core: &[u8]) -> Result<Shape, String> {
    let mut s = Shape::default();
    for payload in Parser::new(0).parse_all(core) {
        match payload.map_err(|e| e.to_string())? {
            Payload::ImportSection(reader) => {
                for import in reader.into_imports() {
                    let import = import.map_err(|e| e.to_string())?;
                    match import.ty {
                        TypeRef::Func(ty) => {
                            s.funcs
                                .push((import.module.to_owned(), import.name.to_owned(), ty));
                        }
                        TypeRef::Global(_) => {
                            s.globals
                                .push((import.module.to_owned(), import.name.to_owned()));
                        }
                        TypeRef::Memory(m) if import.module == "env" && s.memory.is_none() => {
                            s.memory = Some(m);
                        }
                        _ => {
                            return Err(format!(
                                "unexpected import {}.{} in the TeaVM module",
                                import.module, import.name
                            ));
                        }
                    }
                }
            }
            Payload::FunctionSection(reader) => {
                for ty in reader {
                    s.defined.push(ty.map_err(|e| e.to_string())?);
                }
            }
            Payload::ExportSection(reader) => {
                for export in reader {
                    let export = export.map_err(|e| e.to_string())?;
                    if export.kind == ExternalKind::Func {
                        s.exports.insert(export.name.to_owned(), export.index);
                    }
                }
            }
            Payload::DataSection(reader) => {
                for data in reader {
                    let data = data.map_err(|e| e.to_string())?;
                    if let wasmparser::DataKind::Active { offset_expr, .. } = data.kind {
                        let mut ops = offset_expr.get_operators_reader();
                        if let Ok(wasmparser::Operator::I32Const { value }) = ops.read() {
                            let end = u64::from(value.cast_unsigned()) + data.data.len() as u64;
                            s.data_end = s.data_end.max(end);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    s.types = func_types(core)?;
    Ok(s)
}

/// The function types of the module by type index.
fn func_types(core: &[u8]) -> Result<Vec<Option<FuncType>>, String> {
    let mut types = Vec::new();
    for payload in Parser::new(0).parse_all(core) {
        if let Payload::TypeSection(reader) = payload.map_err(|e| e.to_string())? {
            for group in reader {
                for sub in group.map_err(|e| e.to_string())?.into_types() {
                    types.push(match sub.composite_type.inner {
                        CompositeInnerType::Func(f) => Some(f),
                        _ => None,
                    });
                }
            }
        }
    }
    Ok(types)
}

/// Whether an import's module is a WIT interface (stays an import of the component).
fn is_wit(module: &str) -> bool {
    module.contains(':') && !module.starts_with("wasm:")
}

/// How a JavaScript import is replaced when the SDK has no shim for it: the JavaScript
/// interop (strings, JSO, stack traces) only sets itself up at the start and gets neutral
/// values; whatever would compute a wrong result without JavaScript (the clock, `Math`) traps.
fn stand_in(module: &str) -> Body {
    match module {
        "teavm" | "teavmJso" | "teavmMemory" | "wasm:js-string" => Body::Default,
        _ => Body::Trap,
    }
}

/// The new function indexes.
struct Plan {
    /// The new index of each old function index.
    map: Vec<u32>,
    /// By old import ordinal: the new index of a kept import.
    kept: Vec<Option<u32>>,
    /// The stand-ins: old import ordinal and body.
    stands: Vec<(usize, Body)>,
}

fn plan(s: &Shape) -> Result<Plan, String> {
    let mut how = Vec::new();
    let mut kept = vec![None; s.funcs.len()];
    let mut k = 0u32;
    for (i, (module, name, _)) in s.funcs.iter().enumerate() {
        if is_wit(module) {
            kept[i] = Some(k);
            k += 1;
            how.push(None);
            continue;
        }
        let target = if module == SELF {
            Some(name.clone())
        } else {
            Some(format!("{SHIM}{module}.{name}"))
        };
        let stand = match target.and_then(|t| s.exports.get(&t).copied()) {
            Some(index) => Stand::Call(index),
            None if module == SELF => {
                return Err(format!("the module has no export {name} for {SELF}.{name}"));
            }
            None => Stand::Body(stand_in(module)),
        };
        how.push(Some(stand));
    }
    let imports = s.funcs.len() as u32;
    let defined = s.defined.len() as u32;
    let mut stands = Vec::new();
    let mut map = vec![0; s.funcs.len()];
    for (i, h) in how.iter().enumerate() {
        map[i] = match h {
            None => kept[i].unwrap_or(0),
            Some(Stand::Call(old)) => {
                if *old < imports {
                    return Err(format!("{} exports an import", s.funcs[i].1));
                }
                k + (old - imports)
            }
            Some(Stand::Body(body)) => {
                stands.push((i, *body));
                k + defined + stands.len() as u32 - 1
            }
        };
    }
    map.extend((0..defined).map(|j| k + j));
    Ok(Plan { map, kept, stands })
}

/// The reencoder with the new function indexes.
struct Remap<'a>(&'a [u32]);

impl Reencode for Remap<'_> {
    type Error = String;

    fn function_index(&mut self, func: u32) -> Result<u32, reencode::Error<String>> {
        self.0
            .get(func as usize)
            .copied()
            .ok_or_else(|| reencode::Error::UserError(format!("function {func} out of range")))
    }
}

fn err(e: reencode::Error<String>) -> String {
    e.to_string()
}

/// A body that returns zero or null for each result, or traps.
fn stand_body(ty: &FuncType, body: Body) -> Result<Function, String> {
    let mut f = Function::new([]);
    match body {
        Body::Trap => {
            f.instruction(&Instruction::Unreachable);
        }
        Body::Default => {
            for result in ty.results() {
                match result {
                    wasmparser::ValType::I32 => f.instruction(&Instruction::I32Const(0)),
                    wasmparser::ValType::I64 => f.instruction(&Instruction::I64Const(0)),
                    wasmparser::ValType::F32 => f.instruction(&Instruction::F32Const(0.0.into())),
                    wasmparser::ValType::F64 => f.instruction(&Instruction::F64Const(0.0.into())),
                    wasmparser::ValType::Ref(r) if r.is_nullable() => {
                        let heap = RoundtripReencoder
                            .heap_type(r.heap_type())
                            .map_err(|e| e.to_string())?;
                        f.instruction(&Instruction::RefNull(heap))
                    }
                    // A non-null external reference: an i31 seen from outside.
                    wasmparser::ValType::Ref(r) if r.is_extern_ref() => f
                        .instruction(&Instruction::I32Const(0))
                        .instruction(&Instruction::RefI31)
                        .instruction(&Instruction::ExternConvertAny),
                    _ => f.instruction(&Instruction::Unreachable),
                };
            }
        }
    }
    f.instruction(&Instruction::End);
    Ok(f)
}

/// Whether an export stays an export of the core module.
fn keeps(name: &str) -> bool {
    name.contains('#') || name.starts_with("cabi_post_") || name == "cabi_realloc"
}

/// Rewrites TeaVM's core module into one a component can hold (see the module docs).
///
/// # Errors
/// Not a TeaVM module of the expected shape.
pub fn adapt(core: &[u8]) -> Result<Vec<u8>, String> {
    let s = shape(core)?;
    let plan = plan(&s)?;
    let memory = s
        .memory
        .ok_or("the TeaVM module imports no memory (build it with the WebAssembly GC target)")?;
    let heap_offset = i32::try_from((s.data_end + 7) & !7).map_err(|e| e.to_string())?;
    let mut re = Remap(&plan.map);

    let mut types = TypeSection::new();
    let mut imports = ImportSection::new();
    let mut functions = FunctionSection::new();
    let mut globals = GlobalSection::new();
    let mut exports = ExportSection::new();
    let mut start = None;
    let mut elements = None;
    let mut code = CodeSection::new();
    let mut names = None;
    let mut tables = None;
    let mut tags = None;
    let mut data = None;

    for (module, name) in &s.globals {
        let value = match (module.as_str(), name.as_str()) {
            ("teavmMemory", "heapOffset") => heap_offset,
            ("teavmMemory", "maxSize") => MAX_HEAP,
            _ => return Err(format!("unexpected global import {module}.{name}")),
        };
        globals.global(
            GlobalType {
                val_type: ValType::I32,
                mutable: false,
                shared: false,
            },
            &ConstExpr::i32_const(value),
        );
    }

    for payload in Parser::new(0).parse_all(core) {
        let payload = payload.map_err(|e| e.to_string())?;
        match payload {
            Payload::Version { .. } | Payload::End(_) | Payload::DataCountSection { .. } => {}
            Payload::TypeSection(reader) => {
                for group in reader {
                    let group = group.map_err(|e| e.to_string())?;
                    re.parse_recursive_type_group(types.ty(), group)
                        .map_err(err)?;
                }
            }
            Payload::ImportSection(reader) => {
                let mut ordinal = 0usize;
                for import in reader.into_imports() {
                    let import = import.map_err(|e| e.to_string())?;
                    if let TypeRef::Func(ty) = import.ty {
                        if plan.kept.get(ordinal).is_some_and(Option::is_some) {
                            imports.import(import.module, import.name, EntityType::Function(ty));
                        }
                        ordinal += 1;
                    }
                }
            }
            Payload::FunctionSection(reader) => {
                for ty in reader {
                    functions.function(ty.map_err(|e| e.to_string())?);
                }
            }
            Payload::GlobalSection(reader) => {
                for global in reader {
                    re.parse_global(&mut globals, global.map_err(|e| e.to_string())?)
                        .map_err(err)?;
                }
            }
            Payload::ExportSection(reader) => {
                for export in reader {
                    let export = export.map_err(|e| e.to_string())?;
                    if export.kind == ExternalKind::Func && keeps(export.name) {
                        let index = re.function_index(export.index).map_err(err)?;
                        exports.export(export.name, ExportKind::Func, index);
                    }
                }
            }
            Payload::StartSection { func, .. } => {
                start = Some(re.function_index(func).map_err(err)?);
            }
            Payload::ElementSection(reader) => {
                let mut section = ElementSection::new();
                re.parse_element_section(&mut section, reader)
                    .map_err(err)?;
                elements = Some(section);
            }
            Payload::CodeSectionStart { .. } => {}
            Payload::CodeSectionEntry(body) => {
                re.parse_function_body(&mut code, body).map_err(err)?;
            }
            Payload::CustomSection(reader) => {
                if reader.name() == "name" {
                    names = Some(function_names(
                        reader.data(),
                        reader.data_offset(),
                        &plan.map,
                    )?);
                }
            }
            Payload::TableSection(reader) => {
                let mut section = TableSection::new();
                re.parse_table_section(&mut section, reader).map_err(err)?;
                tables = Some(section);
            }
            Payload::TagSection(reader) => {
                let mut section = TagSection::new();
                re.parse_tag_section(&mut section, reader).map_err(err)?;
                tags = Some(section);
            }
            Payload::DataSection(reader) => {
                let mut section = DataSection::new();
                re.parse_data_section(&mut section, reader).map_err(err)?;
                data = Some(section);
            }
            Payload::MemorySection(_) => {
                return Err("the TeaVM module defines a memory of its own".to_owned());
            }
            p => {
                return Err(format!("unexpected section in the TeaVM module: {p:?}"));
            }
        }
    }

    let mut names = names.unwrap_or_default();
    for (ordinal, body) in &plan.stands {
        let (module, name, ty) = &s.funcs[*ordinal];
        functions.function(*ty);
        let f = s
            .types
            .get(*ty as usize)
            .and_then(Option::as_ref)
            .ok_or_else(|| format!("{module}.{name} has no function type"))?;
        code.function(&stand_body(f, *body)?);
        let label = match body {
            Body::Trap => format!("unavailable {module}.{name}"),
            Body::Default => format!("stand-in {module}.{name}"),
        };
        names.insert(plan.map[*ordinal], label);
    }
    exports.export("memory", ExportKind::Memory, 0);
    let mut memories = MemorySection::new();
    memories.memory(MemoryType {
        minimum: memory.initial,
        maximum: memory.maximum,
        memory64: false,
        shared: false,
        page_size_log2: None,
    });

    let mut out = Module::new();
    out.section(&types);
    out.section(&imports);
    out.section(&functions);
    if let Some(tables) = &tables {
        out.section(tables);
    }
    out.section(&memories);
    if let Some(tags) = &tags {
        out.section(tags);
    }
    out.section(&globals);
    out.section(&exports);
    if let Some(start) = start {
        out.section(&StartSection {
            function_index: start,
        });
    }
    if let Some(elements) = &elements {
        out.section(elements);
    }
    if let Some(data) = &data {
        out.section(&DataCountSection { count: data.len() });
    }
    out.section(&code);
    if let Some(data) = &data {
        out.section(data);
    }
    let mut map = NameMap::new();
    for (index, name) in &names {
        map.append(*index, name);
    }
    let mut section = NameSection::new();
    section.functions(&map);
    out.section(&section);
    Ok(out.finish())
}

/// The function names of a name section, by new index (dropped imports leave theirs).
fn function_names(data: &[u8], offset: u64, map: &[u32]) -> Result<BTreeMap<u32, String>, String> {
    let mut names = BTreeMap::new();
    for sub in NameSectionReader::new(wasmparser::BinaryReader::new(data, offset)) {
        if let Ok(Name::Function(map_reader)) = sub {
            // Names are only for backtraces: a malformed map ends them.
            for naming in map_reader.into_iter().map_while(Result::ok) {
                if let Some(&new) = map.get(naming.index as usize) {
                    names.entry(new).or_insert_with(|| naming.name.to_owned());
                }
            }
        }
    }
    Ok(names)
}

/// The world of Java plugins: the guest world and the WASI functions of the SDK's shims (the
/// wall clock for `System.currentTimeMillis`, random numbers for `Math.random`), which the layer
/// links for every guest.
const JAVA_WORLD: [(&str, &str); 3] = [
    (
        "wasi-clocks.wit",
        "package wasi:clocks@0.2.0;\n\ninterface wall-clock {\n    record datetime {\n        seconds: u64,\n        nanoseconds: u32,\n    }\n\n    now: func() -> datetime;\n}\n",
    ),
    (
        "wasi-random.wit",
        "package wasi:random@0.2.0;\n\ninterface random {\n    get-random-u64: func() -> u64;\n}\n",
    ),
    (
        "java.wit",
        "package soulshale:java;\n\nworld plugin {\n    include soulshale:guest/plugin;\n    import wasi:clocks/wall-clock@0.2.0;\n    import wasi:random/random@0.2.0;\n}\n",
    ),
];

/// Makes the component: adapts TeaVM's module, embeds the world of Java plugins over the WIT
/// folder `wit` (the guest package) and encodes the component.
///
/// # Errors
/// The module or the WIT is not as expected, or the module does not fit the world.
pub fn componentize(core: &[u8], wit: &Path) -> Result<Vec<u8>, String> {
    let mut module = adapt(core)?;
    let mut resolve = wit_parser::Resolve::default();
    resolve.push_dir(wit).map_err(|e| format!("{e:#}"))?;
    let mut package = None;
    for (name, text) in JAVA_WORLD {
        package = Some(resolve.push_str(name, text).map_err(|e| format!("{e:#}"))?);
    }
    let package = package.ok_or("no world")?;
    let world = resolve
        .select_world(&[package], Some("plugin"))
        .map_err(|e| format!("{e:#}"))?;
    wit_component::embed_component_metadata(
        &mut module,
        &resolve,
        world,
        wit_component::StringEncoding::UTF8,
        false,
    )
    .map_err(|e| format!("{e:#}"))?;
    wit_component::ComponentEncoder::default()
        .validate(true)
        .module(&module)
        .map_err(|e| format!("{e:#}"))?
        .encode()
        .map_err(|e| format!("{e:#}"))
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "a test: a failed step fails it")]
mod tests {
    use super::*;

    /// Many imports, kept and replaced in turn: each keeps its place among the kept ones, and
    /// planning stays linear (a quadratic lookup takes minutes at this size).
    #[test]
    fn plan_maps_many_imports() {
        let n = 200_000;
        let mut s = Shape::default();
        for i in 0..n {
            let module = if i % 2 == 0 {
                "soulshale:guest/api"
            } else {
                "teavm"
            };
            s.funcs.push((module.into(), format!("f{i}"), 0));
        }
        s.defined = vec![0; 3];
        let plan = plan(&s).expect("plan");
        let k = (n / 2) as u32;
        for i in 0..n {
            let half = (i / 2) as u32;
            if i % 2 == 0 {
                assert_eq!(plan.kept[i], Some(half));
                assert_eq!(plan.map[i], half);
            } else {
                assert_eq!(plan.kept[i], None);
                assert_eq!(plan.map[i], k + 3 + half);
            }
        }
        assert_eq!(&plan.map[n..], &[k, k + 1, k + 2]);
        assert_eq!(plan.stands.len(), n / 2);
    }
}
