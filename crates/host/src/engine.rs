//! The wasmtime engine: one per layer, made when the first guest loads. Epoch interruption with
//! a ticker thread (1 ms, only while guests are loaded) and the cache of compiled components.

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use sha2::{Digest, Sha256};
use wasmtime::component::Component;
use wasmtime::{Collector, Config, Engine};

/// The epochs since the engine started (one per millisecond while guests are loaded).
static EPOCH: AtomicU64 = AtomicU64::new(0);
/// The loaded guests (the ticker runs while there are any).
static GUESTS: AtomicUsize = AtomicUsize::new(0);
static TICKER: Mutex<bool> = Mutex::new(false);
static ENGINE: OnceLock<Result<Engine, String>> = OnceLock::new();

/// One epoch.
pub const EPOCH_MS: u64 = 1;

/// The largest stack a guest's code may use.
const MAX_STACK: usize = 512 * 1024;

/// The current epoch.
pub fn epoch() -> u64 {
    EPOCH.load(Ordering::Relaxed)
}

/// The CPU time this thread used; none where the system does not tell.
pub fn thread_time() -> Option<Duration> {
    #[cfg(unix)]
    {
        let t = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
        let nanos = u32::try_from(t.tv_nsec).ok()?;
        Some(Duration::new(u64::try_from(t.tv_sec).ok()?, nanos))
    }
    #[cfg(not(unix))]
    None
}

/// The engine.
///
/// # Errors
/// wasmtime refused the configuration (an unsupported platform).
pub fn engine() -> Result<&'static Engine, String> {
    ENGINE
        .get_or_init(|| {
            let mut config = Config::new();
            config.wasm_component_model(true);
            config.epoch_interruption(true);
            config.max_wasm_stack(MAX_STACK);
            config.parallel_compilation(true);
            // Guests built for WebAssembly GC (Java through TeaVM) keep their objects in a GC
            // heap; the copying collector frees cycles too, and the heap grows through the
            // store's limiter like linear memory.
            config.collector(Collector::Copying);
            Engine::new(&config).map_err(|e| format!("{e}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// A guest is loaded: runs the ticker while any are.
///
/// # Errors
/// The ticker did not start: without it nothing would stop the guest, so it may not run.
pub fn guest_added() -> Result<(), String> {
    let engine = engine()?;
    GUESTS.fetch_add(1, Ordering::AcqRel);
    let mut running = TICKER.lock().unwrap_or_else(PoisonError::into_inner);
    if *running {
        return Ok(());
    }
    *running = true;
    let spawned = std::thread::Builder::new()
        .name("wasm-epoch".to_owned())
        .spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(EPOCH_MS));
                if GUESTS.load(Ordering::Acquire) == 0 {
                    let mut running = TICKER.lock().unwrap_or_else(PoisonError::into_inner);
                    if GUESTS.load(Ordering::Acquire) == 0 {
                        *running = false;
                        return;
                    }
                }
                EPOCH.fetch_add(1, Ordering::Relaxed);
                engine.increment_epoch();
            }
        });
    if let Err(e) = spawned {
        *running = false;
        GUESTS.fetch_sub(1, Ordering::AcqRel);
        return Err(format!(
            "the thread that watches its deadlines did not start: {e}"
        ));
    }
    Ok(())
}

/// A guest was removed.
pub fn guest_removed() {
    GUESTS.fetch_sub(1, Ordering::AcqRel);
}

fn hex(digest: impl AsRef<[u8]>) -> String {
    let digest = digest.as_ref().iter();
    digest.map(|b| format!("{b:02x}")).collect()
}

/// The key of a component's compiled code: its SHA-256, this wasmtime and the CPU features.
fn cache_key(engine: &Engine, bytes: &[u8]) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    engine.precompile_compatibility_hash().hash(&mut hasher);
    format!("{}-{:016x}", hex(Sha256::digest(bytes)), hasher.finish())
}

/// The folder of the compiled code. That code runs as part of the server, so the folder and
/// its files are used only when nobody but the server's user can write them.
mod cache {
    use std::fs::{File, Metadata, OpenOptions};
    use std::io::{self, Read as _, Write as _};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[cfg(unix)]
    fn private(meta: &Metadata) -> bool {
        use std::os::unix::fs::MetadataExt as _;
        let ours = [0, rustix::process::geteuid().as_raw()].contains(&meta.uid());
        ours && meta.mode() & 0o022 == 0
    }

    #[cfg(not(unix))]
    fn private(_: &Metadata) -> bool {
        true
    }

    /// Whether the folder may be used; makes it, and closes it for others where it can.
    pub fn usable(dir: &Path) -> bool {
        let _ = std::fs::create_dir_all(dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        let usable = std::fs::metadata(dir).is_ok_and(|m| private(&m));
        static SAID: AtomicBool = AtomicBool::new(false);
        if !usable && !SAID.swap(true, Ordering::Relaxed) {
            crate::native::warn(&format!(
                "other users can write {}, so compiled code is not kept there and every start \
                 compiles the plugins again; make it writable only for the server's user",
                dir.display()
            ));
        }
        usable
    }

    /// The content of a file nobody else could have written.
    pub fn read(path: &Path) -> Option<Vec<u8>> {
        let mut file = File::open(path).ok()?;
        if !private(&file.metadata().ok()?) {
            return None;
        }
        let mut out = Vec::new();
        file.read_to_end(&mut out).ok()?;
        Some(out)
    }

    /// Writes a file whole, for the server's user only.
    pub fn write(path: &Path, data: &[u8]) -> io::Result<()> {
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(format!(".{}.tmp", std::process::id()));
        let tmp = std::path::PathBuf::from(tmp);
        let _ = std::fs::remove_file(&tmp);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let written = options.open(&tmp).and_then(|mut f| f.write_all(data));
        let done = written.and_then(|()| std::fs::rename(&tmp, path));
        if done.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        done
    }
}

/// Components compiled ahead ([`prepare`]), by key, until their load takes them.
static READY: Mutex<Vec<(String, Result<Component, String>)>> = Mutex::new(Vec::new());

/// The compiled code of the cache for `key`.
fn cached(engine: &Engine, key: &str, cache: &Path) -> Option<Component> {
    if !cache::usable(cache) {
        return None;
    }
    let code = cache::read(&cache.join(format!("{key}.cwasm")))?;
    let expected = cache::read(&cache.join(format!("{key}.sha256")))?;
    if hex(Sha256::digest(&code)).as_bytes() != expected.trim_ascii() {
        return None;
    }
    // SAFETY: the layer wrote this file with `serialize` for this engine (the key holds its
    // compatibility hash), only the server's user can write it, and its content is the one
    // whose hash the layer wrote.
    unsafe { Component::deserialize(engine, &code) }.ok()
}

/// Compiles a component and keeps its code in the cache.
fn build(engine: &Engine, key: &str, bytes: &[u8], cache: &Path) -> Result<Component, String> {
    let component = Component::new(engine, bytes).map_err(|e| format!("{e:#}"))?;
    if cache::usable(cache)
        && let Ok(code) = component.serialize()
        && cache::write(&cache.join(format!("{key}.cwasm")), &code).is_ok()
    {
        let sum = hex(Sha256::digest(&code));
        let _ = cache::write(&cache.join(format!("{key}.sha256")), sum.as_bytes());
    }
    Ok(component)
}

/// Compiles a component, or takes it from [`prepare`] or from the cache in `cache`.
///
/// # Errors
/// Not a valid component.
pub fn compile(bytes: &[u8], cache: &Path) -> Result<Component, String> {
    let engine = engine()?;
    let key = cache_key(engine, bytes);
    let mut ready = READY.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(i) = ready.iter().position(|(k, _)| *k == key) {
        return ready.swap_remove(i).1;
    }
    drop(ready);
    match cached(engine, &key, cache) {
        Some(c) => Ok(c),
        None => build(engine, &key, bytes, cache),
    }
}

/// Whether [`compile`] would have to compile the component.
pub fn needs_compiling(bytes: &[u8], cache: &Path) -> bool {
    let Ok(engine) = engine() else {
        return false;
    };
    let key = cache_key(engine, bytes);
    let mut ready = READY.lock().unwrap_or_else(PoisonError::into_inner);
    if ready.iter().any(|(k, _)| *k == key) {
        return false;
    }
    if let Some(component) = cached(engine, &key, cache) {
        ready.push((key, Ok(component)));
        return false;
    }
    true
}

/// Drops what was prepared and not loaded (a plugin that was refused).
pub fn forget_prepared() {
    READY.lock().unwrap_or_else(PoisonError::into_inner).clear();
}

/// Compiles components on a thread of its own while the server ticks, on a few cores, and
/// calls `then`: their [`compile`] is quick after that. False when the thread did not start.
pub fn prepare(files: Vec<Vec<u8>>, cache: PathBuf, then: impl FnOnce() + Send + 'static) -> bool {
    let work = move || {
        let compile = || {
            for bytes in files {
                let Ok(engine) = engine() else { return };
                let key = cache_key(engine, &bytes);
                let built = build(engine, &key, &bytes, &cache);
                let mut ready = READY.lock().unwrap_or_else(PoisonError::into_inner);
                ready.push((key, built));
            }
        };
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        let pool = rayon::ThreadPoolBuilder::new().num_threads((cores / 4).clamp(1, 4));
        match pool.build() {
            Ok(pool) => pool.install(compile),
            Err(_) => compile(),
        }
        then();
    };
    let thread = std::thread::Builder::new().name("wasm-compile".to_owned());
    thread.spawn(work).is_ok()
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "a test: a failed step fails it")]
mod tests {
    use wasm_encoder::{
        BlockType, CodeSection, ConstExpr, ExportKind, ExportSection, Function, FunctionSection,
        GlobalSection, GlobalType, HeapType, Instruction, MemorySection, MemoryType, Module,
        RefType, StorageType, TableSection, TableType, TypeSection, ValType,
    };
    use wasmtime::{Instance, Store, Trap};

    use super::*;
    use crate::state::Limiter;

    /// A core module with garbage-collected arrays: `bomb` keeps megabyte arrays alive without
    /// end, `churn` drops every array it makes without end.
    fn gc_guest() -> Vec<u8> {
        let bytes = HeapType::Concrete(0);
        let keep = RefType {
            nullable: true,
            heap_type: HeapType::Concrete(1),
        };
        let mut types = TypeSection::new();
        types.ty().array(&StorageType::I8, true);
        types.ty().array(
            &StorageType::Val(ValType::Ref(RefType {
                nullable: true,
                heap_type: bytes,
            })),
            true,
        );
        types.ty().function([], []);
        let mut functions = FunctionSection::new();
        functions.function(2).function(2);
        let mut globals = GlobalSection::new();
        globals.global(
            GlobalType {
                val_type: ValType::Ref(keep),
                mutable: true,
                shared: false,
            },
            &ConstExpr::ref_null(HeapType::Concrete(1)),
        );
        globals.global(
            GlobalType {
                val_type: ValType::I32,
                mutable: true,
                shared: false,
            },
            &ConstExpr::i32_const(0),
        );
        let mut exports = ExportSection::new();
        exports
            .export("bomb", ExportKind::Func, 0)
            .export("churn", ExportKind::Func, 1);
        let mut bomb = Function::new([]);
        for i in [
            Instruction::I32Const(1 << 16),
            Instruction::ArrayNewDefault(1),
            Instruction::GlobalSet(0),
            Instruction::Loop(BlockType::Empty),
            Instruction::GlobalGet(0),
            Instruction::GlobalGet(1),
            Instruction::I32Const(1 << 20),
            Instruction::ArrayNewDefault(0),
            Instruction::ArraySet(1),
            Instruction::GlobalGet(1),
            Instruction::I32Const(1),
            Instruction::I32Add,
            Instruction::GlobalSet(1),
            Instruction::Br(0),
            Instruction::End,
            Instruction::End,
        ] {
            bomb.instruction(&i);
        }
        let mut churn = Function::new([]);
        for i in [
            Instruction::Loop(BlockType::Empty),
            Instruction::I32Const(1 << 12),
            Instruction::ArrayNewDefault(0),
            Instruction::Drop,
            Instruction::Br(0),
            Instruction::End,
            Instruction::End,
        ] {
            churn.instruction(&i);
        }
        let mut code = CodeSection::new();
        code.function(&bomb).function(&churn);
        let mut module = Module::new();
        module
            .section(&types)
            .section(&functions)
            .section(&globals)
            .section(&exports)
            .section(&code);
        module.finish()
    }

    /// A store with the layer's limiter and an instance of [`gc_guest`].
    fn gc_instance(max_memory: usize) -> (Store<Limiter>, Instance) {
        let engine = engine().expect("the engine");
        let module = wasmtime::Module::new(engine, gc_guest()).expect("a valid module");
        let mut store = Store::new(
            engine,
            Limiter {
                max_memory,
                memory: 0,
            },
        );
        store.limiter(|l| l);
        store.set_epoch_deadline(u64::MAX / 2);
        let instance = Instance::new(&mut store, &module, &[]).expect("it instantiates");
        (store, instance)
    }

    /// A module with eight tables of `min` elements and a memory of none: `grow` lets every table
    /// grow by a million elements and returns how many of them grew.
    fn table_guest(min: u64) -> Vec<u8> {
        const TABLES: u32 = 8;
        let mut types = TypeSection::new();
        types.ty().function([], [ValType::I32]);
        let mut functions = FunctionSection::new();
        functions.function(0);
        let mut tables = TableSection::new();
        for _ in 0..TABLES {
            tables.table(TableType {
                element_type: RefType::FUNCREF,
                table64: false,
                minimum: min,
                maximum: None,
                shared: false,
            });
        }
        let mut memories = MemorySection::new();
        memories.memory(MemoryType {
            minimum: 0,
            maximum: None,
            memory64: false,
            shared: false,
            page_size_log2: None,
        });
        let mut exports = ExportSection::new();
        exports.export("grow", ExportKind::Func, 0);
        let mut grow = Function::new([]);
        grow.instruction(&Instruction::I32Const(0));
        for table in 0..TABLES {
            for i in [
                Instruction::RefNull(HeapType::FUNC),
                Instruction::I32Const(1_000_000),
                Instruction::TableGrow(table),
                Instruction::I32Const(-1),
                Instruction::I32Ne,
                Instruction::I32Add,
            ] {
                grow.instruction(&i);
            }
        }
        grow.instruction(&Instruction::End);
        let mut code = CodeSection::new();
        code.function(&grow);
        let mut module = Module::new();
        module
            .section(&types)
            .section(&functions)
            .section(&tables)
            .section(&memories)
            .section(&exports)
            .section(&code);
        module.finish()
    }

    #[cfg(unix)]
    #[test]
    fn code_others_could_have_written_is_not_used() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("wasm-cache-{}", std::process::id()));
        let mode = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
        };
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a folder");
        mode(&dir, 0o777);
        assert!(cache::usable(&dir), "the folder is closed for others");
        let folder = std::fs::metadata(&dir).expect("it is there");
        assert_eq!(folder.permissions().mode() & 0o777, 0o700);

        let engine = engine().expect("the engine");
        let bytes = wasm_encoder::Component::new().finish();
        let key = cache_key(engine, &bytes);
        build(engine, &key, &bytes, &dir).expect("an empty component");
        assert!(cached(engine, &key, &dir).is_some());
        let code = dir.join(format!("{key}.cwasm"));
        mode(&code, 0o666);
        assert!(cached(engine, &key, &dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tables_and_instances_count_to_the_limits() {
        let engine = engine().expect("the engine");
        let store = || {
            let mut store = Store::new(
                engine,
                Limiter {
                    max_memory: 16 << 20,
                    memory: 0,
                },
            );
            store.limiter(|l| l);
            store.set_epoch_deadline(u64::MAX / 2);
            store
        };
        // Tables that grow, and tables that start large: 8 MB each, in a limit of 16 MiB.
        let module = wasmtime::Module::new(engine, table_guest(0)).expect("a valid module");
        let mut small = store();
        let instance = Instance::new(&mut small, &module, &[]).expect("it instantiates");
        let grow = instance
            .get_typed_func::<(), i32>(&mut small, "grow")
            .expect("grow");
        assert_eq!(grow.call(&mut small, ()).expect("it runs"), 2);
        let large = wasmtime::Module::new(engine, table_guest(1_000_000)).expect("a valid module");
        assert!(Instance::new(&mut store(), &large, &[]).is_err());

        // Instances, each with a memory and tables of no size.
        let mut many = store();
        let made = (0..1000)
            .take_while(|_| Instance::new(&mut many, &module, &[]).is_ok())
            .count();
        assert!((1..=100).contains(&made), "{made} instances");
    }

    #[test]
    fn the_gc_heap_counts_to_the_memory_limit_and_stops_at_a_deadline() {
        const MAX: usize = 16 << 20;
        // Objects kept alive: the heap grows through the limiter and no further.
        let (mut store, instance) = gc_instance(MAX);
        let bomb = instance
            .get_typed_func::<(), ()>(&mut store, "bomb")
            .expect("bomb");
        let stopped = bomb.call(&mut store, ()).expect_err("the limit stops it");
        let used = store.data().memory;
        assert!((MAX / 4..=MAX).contains(&used), "{used} bytes: {stopped:?}");

        // Garbage only: it is collected within the limit, and the loop ends at its deadline.
        let (mut store, instance) = gc_instance(MAX);
        let churn = instance
            .get_typed_func::<(), ()>(&mut store, "churn")
            .expect("churn");
        store.set_epoch_deadline(1);
        let ticker = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(200));
            engine().expect("the engine").increment_epoch();
        });
        let stopped = churn
            .call(&mut store, ())
            .expect_err("the deadline stops it");
        ticker.join().expect("the ticker");
        assert_eq!(stopped.downcast_ref::<Trap>(), Some(&Trap::Interrupt));
        assert!(store.data().memory <= MAX);
    }
}
