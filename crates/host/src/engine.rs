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

/// A guest was loaded: runs the ticker while any are.
pub fn guest_added() {
    GUESTS.fetch_add(1, Ordering::AcqRel);
    let mut running = TICKER.lock().unwrap_or_else(PoisonError::into_inner);
    if *running {
        return;
    }
    let Ok(engine) = engine() else {
        return;
    };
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
    if spawned.is_err() {
        *running = false;
    }
}

/// A guest was removed.
pub fn guest_removed() {
    GUESTS.fetch_sub(1, Ordering::AcqRel);
}

/// The key of a component's compiled code: its SHA-256, this wasmtime and the CPU features.
fn cache_key(engine: &Engine, bytes: &[u8]) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    engine.precompile_compatibility_hash().hash(&mut hasher);
    let digest = Sha256::digest(bytes);
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("{hex}-{:016x}", hasher.finish())
}

/// Compiles a component, or loads its compiled code from the cache in `cache` (written only by
/// the layer and checked by hash before it is loaded).
///
/// # Errors
/// Not a valid component.
pub fn compile(bytes: &[u8], cache: &Path) -> Result<Component, String> {
    let engine = engine()?;
    let key = cache_key(engine, bytes);
    let file: PathBuf = cache.join(format!("{key}.cwasm"));
    let sum = cache.join(format!("{key}.sha256"));
    if let (Ok(code), Ok(expected)) = (std::fs::read(&file), std::fs::read_to_string(&sum)) {
        let actual: String = Sha256::digest(&code)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if actual == expected.trim() {
            // SAFETY: the layer wrote this file with `serialize` for this engine (the key holds
            // its compatibility hash), and its content is the one whose hash it wrote.
            if let Ok(c) = unsafe { Component::deserialize(engine, &code) } {
                return Ok(c);
            }
        }
    }
    let component = Component::new(engine, bytes).map_err(|e| format!("{e:#}"))?;
    if let Ok(code) = component.serialize() {
        let _ = std::fs::create_dir_all(cache);
        let hash: String = Sha256::digest(&code)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let tmp = cache.join(format!("{key}.tmp"));
        if std::fs::write(&tmp, &code).is_ok() && std::fs::rename(&tmp, &file).is_ok() {
            let _ = std::fs::write(&sum, hash);
        }
    }
    Ok(component)
}
