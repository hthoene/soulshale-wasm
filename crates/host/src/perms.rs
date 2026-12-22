//! `plugins/wasm/permissions.toml`: what the operator grants each guest, and its limits.

use std::path::{Path, PathBuf};

use soulshale_wasm_manifest::{Manifest, dangerous, known};
use toml_edit::{Array, DocumentMut, Item, Table, value};

use crate::guest::Limits;

/// The file a new layer writes.
const DEFAULT: &str = r#"# Capabilities of the WebAssembly plugins.
#
# auto-grant = "safe" grants every safe capability a plugin requests; "none" grants only what
# [grants] lists. Dangerous capabilities are never granted automatically: when a plugin
# requests one, it does not load and the console shows the line to add below.
auto-grant = "safe"

# The most memory (MiB) and the longest hard deadline of tick callbacks (ms) any plugin gets.
max-memory = 1024
max-deadline = 1000

# Capabilities granted per plugin id, e.g.
# my-plugin = ["commands.console", "network.packets"]
[grants]

# Limits per plugin id, e.g.
# [limits.my-plugin]
# memory = 128        # MiB of linear memory (default: what the plugin asks for, else 64)
# deadline = 50       # ms: the hard deadline of tick callbacks (the plugin crashes)
# soft-deadline = 5   # ms: the soft deadline of tick callbacks (a warning, once)
"#;

/// Default memory of a guest in MiB.
const MEMORY_MIB: u64 = 64;
/// Default deadlines in milliseconds.
const TICK: (u64, u64) = (5, 50);
const GLOBAL: (u64, u64) = (1_000, 2_000);
const LIFECYCLE: (u64, u64) = (1_000, 10_000);

/// The operator's grants and limits.
#[derive(Debug)]
pub struct Perms {
    path: PathBuf,
    doc: DocumentMut,
}

impl Perms {
    /// Reads the file (writes the default one when there is none).
    ///
    /// # Errors
    /// The file is not valid TOML.
    pub fn load(dir: &Path) -> Result<Perms, String> {
        let path = dir.join("permissions.toml");
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(_) => {
                let _ = std::fs::write(&path, DEFAULT);
                DEFAULT.to_owned()
            }
        };
        let doc = text
            .parse::<DocumentMut>()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Perms { path, doc })
    }

    fn auto_safe(&self) -> bool {
        self.doc
            .get("auto-grant")
            .and_then(Item::as_str)
            .is_none_or(|v| v != "none")
    }

    fn number(&self, table: Option<&Item>, key: &str) -> Option<u64> {
        table?
            .get(key)?
            .as_integer()
            .and_then(|n| u64::try_from(n).ok())
    }

    /// The capabilities the operator lists for `id`.
    pub fn listed(&self, id: &str) -> Vec<String> {
        self.doc
            .get("grants")
            .and_then(|g| g.get(id))
            .and_then(Item::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Whether `capability` is granted to `id`.
    pub fn granted(&self, id: &str, capability: &str) -> bool {
        (self.auto_safe() && !dangerous(capability))
            || self.listed(id).iter().any(|c| c == capability)
    }

    /// The capabilities `manifest` gets: those it requests and those the operator lists for it
    /// besides (an older plugin does not name every capability it uses), or why it may not load
    /// (with the line to add).
    ///
    /// # Errors
    /// An unknown capability, or one that is not granted.
    pub fn decide(&self, manifest: &Manifest) -> Result<Vec<String>, String> {
        if let Some(c) = manifest.permissions.iter().find(|c| !known(c)) {
            return Err(format!(
                "it requests the unknown capability `{c}` (built for a newer layer?)"
            ));
        }
        let missing: Vec<&String> = manifest
            .permissions
            .iter()
            .filter(|c| !self.granted(&manifest.id, c))
            .collect();
        if missing.is_empty() {
            let mut granted = manifest.permissions.clone();
            granted.extend(self.listed(&manifest.id).into_iter().filter(|c| known(c)));
            granted.sort();
            granted.dedup();
            return Ok(granted);
        }
        let mut line = self.listed(&manifest.id);
        line.extend(missing.iter().map(|c| (*c).clone()));
        let list: Vec<String> = line.iter().map(|c| format!("\"{c}\"")).collect();
        let names: Vec<String> = missing.iter().map(|c| format!("`{c}`")).collect();
        let commands: Vec<String> = missing
            .iter()
            .map(|c| format!("`/wasm grant {} {c}`", manifest.id))
            .collect();
        Err(format!(
            "it requests {} that the operator has not granted; to grant, run {}, or add under [grants] in {}:\n    {} = [{}]",
            names.join(", "),
            commands.join(" and "),
            self.path.display(),
            manifest.id,
            list.join(", "),
        ))
    }

    /// Grants `capability` to `id` and saves the file.
    ///
    /// # Errors
    /// An unknown capability, or the file cannot be written.
    pub fn grant(&mut self, id: &str, capability: &str) -> Result<(), String> {
        if !known(capability) {
            return Err(format!("there is no capability `{capability}`"));
        }
        let grants = self
            .doc
            .entry("grants")
            .or_insert_with(|| Item::Table(Table::new()));
        let Some(grants) = grants.as_table_like_mut() else {
            return Err("[grants] is not a table".to_owned());
        };
        let entry = grants.entry(id).or_insert(value(Array::new()));
        let Some(list) = entry.as_array_mut() else {
            return Err(format!("grants.{id} is not a list"));
        };
        if !list.iter().any(|v| v.as_str() == Some(capability)) {
            list.push(capability);
        }
        std::fs::write(&self.path, self.doc.to_string())
            .map_err(|e| format!("{}: {e}", self.path.display()))
    }

    /// The limits of a guest: the operator's for its id, else what it asks for, else the
    /// defaults, capped by `max-memory` and `max-deadline`.
    pub fn limits(&self, manifest: &Manifest) -> Limits {
        let own = self.doc.get("limits").and_then(|l| l.get(&manifest.id));
        let max_memory = self
            .number(Some(self.doc.as_item()), "max-memory")
            .unwrap_or(1024);
        let max_deadline = self
            .number(Some(self.doc.as_item()), "max-deadline")
            .unwrap_or(1000);
        let memory = self
            .number(own, "memory")
            .or(manifest.memory_mib.map(u64::from))
            .unwrap_or(MEMORY_MIB)
            .clamp(1, max_memory.max(1));
        let hard = self
            .number(own, "deadline")
            .or(manifest.deadline_ms.map(u64::from))
            .unwrap_or(TICK.1)
            .clamp(1, max_deadline.max(1));
        let soft = self
            .number(own, "soft-deadline")
            .unwrap_or(TICK.0)
            .clamp(1, hard);
        Limits {
            memory: usize::try_from(memory << 20).unwrap_or(usize::MAX),
            tick: (soft, hard),
            lifecycle: LIFECYCLE,
            global: (GLOBAL.0, GLOBAL.1.max(hard)),
        }
    }
}
