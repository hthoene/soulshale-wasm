//! `plugins/wasm/permissions.toml`: what the operator grants each guest, and its limits.

use std::path::{Path, PathBuf};

use soulshale_wasm_manifest::{Manifest, called, dangerous, includes, known, no_folder, warning};
use toml_edit::{Array, DocumentMut, Item, Table, value};

use crate::guest::Limits;

/// Why a plugin does not load that names `what`, which this layer does not know, and what to do.
pub fn built_for_newer(what: &str) -> String {
    format!(
        "{what}: it was built for a newer server. Update the server, or build the plugin with the \
         tool of this server's version: cargo install --locked --git \
         https://github.com/hthoene/soulshale-wasm --tag v{} soulshale-wasm-pack",
        env!("CARGO_PKG_VERSION")
    )
}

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

# What a plugin gets of them when it asks for more than the defaults itself; beyond that, set
# its limits below.
auto-memory = 256
auto-deadline = 100

# The defaults of every plugin; each can be set per plugin below.
load = 50           # % of the time the server's ticks may wait for it over long (100: any)
storage = 1024      # MiB its folder may grow to
files = 100000      # files and folders in its folder
log-lines = 50      # lines a second it may log over long (1000 at once)
restart = true      # start it again after a crash: after 10 s, 1 min and 5 min

# The largest plugin file that is loaded (MiB).
max-file = 128

# "keep": a new version of a plugin (the same file name but for the version) keeps what was
# granted. "ask": every changed file waits for `/wasm approve`.
on-update = "keep"

# Capabilities granted per plugin id, e.g.
# my-plugin = ["commands.console", "network.packets"]
[grants]

# Limits per plugin id, e.g.
# [limits.my-plugin]
# memory = 128        # MiB of linear memory (default: what the plugin asks for, else 64)
# deadline = 50       # ms: the hard deadline of tick callbacks (the plugin crashes)
# soft-deadline = 5   # ms: the soft deadline of tick callbacks (a warning, once)
# load = 80           # and storage, files, log-lines, restart as above
"#;

/// Default memory of a guest in MiB.
const MEMORY_MIB: u64 = 64;
/// What a guest gets at most by asking for it itself: memory in MiB, the hard deadline in
/// milliseconds.
const AUTO_MEMORY_MIB: u64 = 256;
const AUTO_DEADLINE: u64 = 100;
/// Default share of the ticks' time in percent, folder in MiB and files, log lines a second.
const LOAD: u64 = 50;
const STORAGE_MIB: u64 = 1024;
const FILES: u64 = 100_000;
const LOG_LINES: u64 = 50;
/// The largest plugin file in MiB.
const MAX_FILE_MIB: u64 = 128;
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

/// The reason and the place of a TOML error, without the file's content.
pub(crate) fn broken(text: &str, e: &toml_edit::TomlError) -> String {
    soulshale_wasm_manifest::place(text, e.message(), e.span())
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
            .map_err(|e| format!("{}: {}", path.display(), broken(&text, &e)))?;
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
            || self.listed(id).iter().any(|c| includes(c, capability))
    }

    /// The dangerous capabilities of a running guest with the capabilities `has`: those, but the
    /// functions of other plugins it may call are the ones the operator lists now.
    pub fn rights(&self, id: &str, has: &[String]) -> Vec<String> {
        let calls = |c: &&String| called(c).is_some();
        let listed = self.listed(id);
        let mut rights: Vec<String> = has
            .iter()
            .filter(|c| dangerous(c) && !calls(c))
            .chain(listed.iter().filter(calls))
            .cloned()
            .collect();
        rights.sort();
        rights.dedup();
        rights
    }

    /// The capabilities `manifest` gets: those it requests and those the operator lists for it
    /// besides (an older plugin does not name every capability it uses), with those of its optional
    /// ones that are granted; or why it may not load (with the line to add).
    ///
    /// # Errors
    /// An unknown capability, or one that is not granted.
    pub fn decide(&self, manifest: &Manifest) -> Result<Vec<String>, String> {
        if let Some(c) = manifest.permissions.iter().find(|c| !known(c)) {
            return Err(no_folder(c).unwrap_or_else(|| {
                built_for_newer(&format!("it requests the unknown capability `{c}`"))
            }));
        }
        let missing: Vec<&String> = manifest
            .permissions
            .iter()
            .filter(|c| !self.granted(&manifest.id, c))
            .collect();
        if missing.is_empty() {
            let mut granted = manifest.permissions.clone();
            granted.extend(self.listed(&manifest.id).into_iter().filter(|c| known(c)));
            let optional = manifest.optional_permissions.keys();
            let has = |c: &&String| known(c) && self.granted(&manifest.id, c);
            granted.extend(optional.filter(has).cloned());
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
        let warnings: Vec<String> = missing
            .iter()
            .filter_map(|c| warning(c))
            .map(|w| format!("\n    Before you grant it: {w}"))
            .collect();
        Err(format!(
            "it requests {} that the operator has not granted; to grant, run {}, or add under [grants] in {}:\n    {} = [{}]{}",
            names.join(", "),
            commands.join(" and "),
            self.path.display(),
            manifest.id,
            list.join(", "),
            warnings.concat(),
        ))
    }

    /// Grants `capability` to `id` and saves the file.
    ///
    /// # Errors
    /// An unknown capability, or the file cannot be written.
    pub fn grant(&mut self, id: &str, capability: &str) -> Result<(), String> {
        if !known(capability) {
            return Err(no_folder(capability)
                .unwrap_or_else(|| format!("there is no capability `{capability}`")));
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

    /// A number of the file itself.
    fn global(&self, key: &str) -> Option<u64> {
        self.number(Some(self.doc.as_item()), key)
    }

    /// The largest plugin file in bytes.
    pub fn max_file(&self) -> u64 {
        self.global("max-file").unwrap_or(MAX_FILE_MIB) << 20
    }

    /// Whether every changed plugin file waits for the operator.
    pub fn ask_on_update(&self) -> bool {
        self.doc.get("on-update").and_then(Item::as_str) == Some("ask")
    }

    /// The limits of a guest: the operator's for its id, else what it asks for (up to
    /// `auto-memory` and `auto-deadline`), else the defaults, capped by `max-memory` and
    /// `max-deadline`; and a line for each wish it did not get.
    pub fn limits(&self, manifest: &Manifest) -> (Limits, Vec<String>) {
        let id = &manifest.id;
        let own = self.doc.get("limits").and_then(|l| l.get(id));
        let max_memory = self.global("max-memory").unwrap_or(1024).max(1);
        let max_deadline = self.global("max-deadline").unwrap_or(1000).max(1);
        let auto_memory = self.global("auto-memory").unwrap_or(AUTO_MEMORY_MIB);
        let auto_deadline = self.global("auto-deadline").unwrap_or(AUTO_DEADLINE);
        let mut notes = Vec::new();
        let mut asked = |key: &str, unit: &str, wish: Option<u32>, default: u64, auto: u64| {
            let wish = wish.map(u64::from)?;
            let auto = auto.max(default);
            if wish > auto && self.number(own, key).is_none() {
                notes.push(format!(
                    "{id} asks for {key} = {wish} {unit} and gets {auto}; to give it more, add \
                     `{key} = {wish}` under [limits.{id}] in {}",
                    self.path.display()
                ));
            }
            Some(wish.min(auto))
        };
        let wished_memory = asked(
            "memory",
            "MiB",
            manifest.memory_mib,
            MEMORY_MIB,
            auto_memory,
        );
        let wished_hard = asked(
            "deadline",
            "ms",
            manifest.deadline_ms,
            TICK.1,
            auto_deadline,
        );
        let memory = self
            .number(own, "memory")
            .or(wished_memory)
            .unwrap_or(MEMORY_MIB)
            .clamp(1, max_memory);
        let hard = self
            .number(own, "deadline")
            .or(wished_hard)
            .unwrap_or(TICK.1)
            .clamp(1, max_deadline);
        let soft = self
            .number(own, "soft-deadline")
            .unwrap_or(TICK.0)
            .clamp(1, hard);
        let either = |key: &str, default: u64| {
            let set = self.number(own, key).or_else(|| self.global(key));
            set.unwrap_or(default)
        };
        let restart = own
            .and_then(|t| t.get("restart"))
            .or_else(|| self.doc.get("restart"))
            .and_then(Item::as_bool);
        let limits = Limits {
            memory: usize::try_from(memory << 20).unwrap_or(usize::MAX),
            tick: (soft, hard),
            lifecycle: LIFECYCLE,
            global: (GLOBAL.0, GLOBAL.1.max(hard)),
            load: either("load", LOAD).clamp(1, 100),
            storage: either("storage", STORAGE_MIB).saturating_mul(1 << 20),
            files: either("files", FILES),
            log_lines: u32::try_from(either("log-lines", LOG_LINES))
                .unwrap_or(u32::MAX)
                .max(1),
            restart: restart.unwrap_or(true),
        };
        (limits, notes)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "a test: a failed step fails it")]
mod tests {
    use super::*;

    fn perms(text: &str) -> Perms {
        Perms {
            path: PathBuf::from("permissions.toml"),
            doc: text.parse().expect("valid TOML"),
        }
    }

    #[test]
    fn the_right_for_a_plugin_includes_its_apis_and_not_the_other_way() {
        let wide = perms("[grants]\ngui = [\"plugins.call.shop\"]");
        let narrow = perms("[grants]\ngui = [\"plugins.call.shop:read\"]");
        for (perms, right, granted) in [
            (&wide, "plugins.call.shop", true),
            (&wide, "plugins.call.shop:read", true),
            (&wide, "plugins.call.shops:read", false),
            (&narrow, "plugins.call.shop:read", true),
            (&narrow, "plugins.call.shop:delete", false),
            (&narrow, "plugins.call.shop", false),
        ] {
            assert_eq!(perms.granted("gui", right), granted, "{right}");
        }
        assert_eq!(narrow.rights("gui", &[]), ["plugins.call.shop:read"]);
        for unknown in ["shop:", ":read", "shop:a:b", "shop:Read", "shop: read"] {
            assert!(!known(&format!("plugins.call.{unknown}")), "{unknown}");
        }
    }

    #[test]
    fn a_plugin_loads_without_its_optional_capabilities() {
        let manifest = Manifest {
            id: "guard".to_owned(),
            permissions: vec!["events".to_owned()],
            optional_permissions: ["commands.watch", "players.read", "from.a.newer.layer"]
                .map(|c| (c.to_owned(), "why".to_owned()))
                .into(),
            ..Manifest::default()
        };
        let decide = |text: &str| perms(text).decide(&manifest);
        let has = |list: &[&str]| Ok(list.iter().map(|c| (*c).to_owned()).collect());
        assert_eq!(decide(DEFAULT), has(&["events", "players.read"]));
        let watch = "[grants]\nguard = [\"commands.watch\"]";
        assert_eq!(
            decide(watch),
            has(&["commands.watch", "events", "players.read"])
        );
        let none = "auto-grant = \"none\"\n[grants]\nguard = [\"events\"]";
        assert_eq!(decide(none), has(&["events"]));
    }

    #[test]
    fn a_plugin_raises_its_own_limits_only_so_far() {
        let mut manifest = Manifest {
            id: "greedy".to_owned(),
            memory_mib: Some(200),
            deadline_ms: Some(80),
            ..Manifest::default()
        };
        let (limits, notes) = perms(DEFAULT).limits(&manifest);
        assert_eq!((limits.memory, limits.tick.1), (200 << 20, 80));
        assert!(notes.is_empty(), "{notes:?}");
        manifest.memory_mib = Some(1024);
        manifest.deadline_ms = Some(1000);
        // Also with a file from before these settings.
        for text in ["", DEFAULT] {
            let (limits, notes) = perms(text).limits(&manifest);
            assert_eq!((limits.memory, limits.tick.1), (256 << 20, 100));
            assert_eq!(notes.len(), 2, "{notes:?}");
            assert_eq!((limits.load, limits.files), (LOAD, FILES));
            assert!(limits.restart);
        }
        let own = "[limits.greedy]\nmemory = 512\ndeadline = 5000\nload = 90\nrestart = false";
        let (limits, notes) = perms(own).limits(&manifest);
        assert_eq!((limits.memory, limits.tick.1), (512 << 20, 1000));
        assert_eq!((limits.load, limits.restart), (90, false));
        assert!(notes.is_empty(), "{notes:?}");
    }
}
