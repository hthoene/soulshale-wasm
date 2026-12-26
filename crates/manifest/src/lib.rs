//! The manifest of a Soulshale WebAssembly plugin and its capabilities.
//!
//! The manifest is TOML in the component's custom section `soulshale:manifest`, written by
//! `soulshale-wasm pack`: who the plugin is, the minimum minor of each interface it imports
//! (`api`, taken from its imports), the capabilities it requests (`permissions`) and its
//! limits. The layer reads it before it compiles the component.

use std::collections::BTreeMap;
use std::fmt::Write as _;

mod read;

pub use read::{place, table};

mod caps {
    include!(concat!(env!("OUT_DIR"), "/caps.rs"));
}

pub use caps::{CAPABILITIES, INTERFACES};
use caps::{NEWER, RETIRED};

/// The name of the custom section.
pub const SECTION: &str = "soulshale:manifest";

/// The prefix of the custom sections with the plugin's language files: `soulshale:lang/<locale>`
/// holds `lang/<locale>.json` (a JSON object of keys and patterns), which the layer registers
/// as the plugin's translations (`soulshale.translations`) before its `load`.
pub const LANG_SECTION: &str = "soulshale:lang/";

/// The longest language file a component may hold, in bytes (the server's limit).
pub const MAX_LANG_BYTES: usize = 4 << 20;

/// The capability of the guest's own files (`/data`), granted by default.
pub const STORAGE: &str = "storage";

/// The start of the capabilities to call restricted functions of another plugin, whose id follows
/// (`plugins.call.shop`), or the name of one of its APIs (`plugins.call.shop:orders`).
pub const CALL: &str = "plugins.call.";

/// The plugin (`shop`) or the API (`shop:orders`) whose restricted functions a capability allows to
/// call.
pub fn called(capability: &str) -> Option<&str> {
    let name = |n: &str| {
        (1..=64).contains(&n.len())
            && n.bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.'))
    };
    capability
        .strip_prefix(CALL)
        .filter(|to| match to.split_once(':') {
            Some((id, api)) => valid_id(id) && name(api),
            None => valid_id(to),
        })
}

/// Whether the capability `has` includes `capability`: itself, and that for a plugin those for its
/// APIs.
pub fn includes(has: &str, capability: &str) -> bool {
    let of = |c| {
        called(c).map(|to: &str| {
            to.split_once(':')
                .map_or((to, None), |(id, api)| (id, Some(api)))
        })
    };
    has == capability
        || matches!((of(has), of(capability)), (Some((a, None)), Some((b, Some(_)))) if a == b)
}

/// The start of the capabilities to read the folder of another plugin, whose name follows
/// (`files.read.WorldGuard`): one directly below the server's `plugins/`.
pub const READ: &str = "files.read.";

/// The folder a capability allows to read: a name that means the same on every system, and never
/// the folder of a layer (`plugins/wasm`, `plugins/openbukkit`), in any spelling.
pub fn read_folder(capability: &str) -> Option<&str> {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"_-+.".contains(&b);
    capability.strip_prefix(READ).filter(|name| {
        let lower = name.to_ascii_lowercase();
        let stem = lower.split('.').next().unwrap_or_default();
        name.len() <= 64
            && name.bytes().all(plain)
            && !name.starts_with('.')
            && !name.ends_with('.')
            && !stem.is_empty()
            && !LAYERS.contains(&stem)
            && !device(stem)
    })
}

/// The folders of the layers that run plugins: this one's holds the grants and the files of all its
/// plugins, the Java layer's (and that of before its rename) its settings and its Java runtime.
const LAYERS: [&str; 3] = ["wasm", "openbukkit", "bukkit"];

/// Why a capability that starts like one to read a folder is none.
pub fn no_folder(capability: &str) -> Option<String> {
    (capability.starts_with(READ) && read_folder(capability).is_none()).then(|| {
        format!(
            "`{capability}` names no folder a plugin may read: `{READ}<folder>` takes the name of \
             one folder in plugins/, of letters, digits and _ - + . (never that of a layer: {})",
            LAYERS.join(", ")
        )
    })
}

/// What the owner of the server has to know before granting a capability, for one whose name does
/// not say it.
pub fn warning(capability: &str) -> Option<String> {
    let folder = read_folder(capability)?;
    Some(format!(
        "{capability} lets it read every file in plugins/{folder}, also the passwords and keys \
         plugins often keep there"
    ))
}

/// How a guest's instances are kept.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Threading {
    /// One instance whose state every world sees; its calls run one after another with the
    /// other shared guests.
    #[default]
    Shared,
    /// One instance per owner (each world, and the global owner); they run in parallel.
    PerOwner,
}

/// A plugin's manifest.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    /// Its id (`[a-z0-9_-]`, unique on the server).
    pub id: String,
    /// Its display name.
    pub name: String,
    /// Its version.
    pub version: String,
    /// Its authors.
    pub authors: Vec<String>,
    /// What it does.
    pub description: String,
    /// Its website.
    pub website: String,
    /// The minimum minor of each interface it imports (`soulshale.players` → 3).
    pub api: BTreeMap<String, u16>,
    /// The capabilities it requests.
    pub permissions: Vec<String>,
    /// The capabilities it runs without, each with what it needs it for.
    pub optional_permissions: BTreeMap<String, String>,
    /// Linear memory it may grow to, in MiB (the operator caps it).
    pub memory_mib: Option<u32>,
    /// The hard deadline of tick callbacks in milliseconds (the operator caps it).
    pub deadline_ms: Option<u32>,
    /// How its instances are kept.
    pub threading: Threading,
    /// The events (by name, `BLOCK_BREAK`) and single actions (`GAMEPLAY_ACTION.HANGING_BREAK`)
    /// that are cancelled while it is crashed: what a plugin that protects something wants until
    /// it runs again.
    pub cancel_on_crash: Vec<String>,
    /// The events (by name, `PLAYER_JOIN`) that may come later while a background task keeps the
    /// plugin busy, so that the server does not wait for it.
    pub late_events: Vec<String>,
    /// It expects each world to have its own game rules, weather, time and difficulty (as
    /// `separate-values` of a native plugin); the server's owner has the last word.
    pub separate_values: bool,
}

fn string(table: &toml::Table, key: &str) -> String {
    table
        .get(key)
        .and_then(toml::Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn strings(table: &toml::Table, key: &str) -> Vec<String> {
    table
        .get(key)
        .and_then(toml::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(toml::Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The most capabilities `optional-permissions` names: the owner reads them all.
const MAX_OPTIONAL: usize = 64;

/// `optional-permissions`: capabilities and their reasons.
fn optional(table: &toml::Table) -> Result<BTreeMap<String, String>, String> {
    let Some(value) = table.get("optional-permissions") else {
        return Ok(BTreeMap::new());
    };
    let wrong = "`optional-permissions` must be a table of capabilities, each with the reason as \
                 text: \"commands.watch\" = \"Refuses commands in a region\"";
    let entries = value.as_table().ok_or(wrong)?;
    if entries.len() > MAX_OPTIONAL {
        return Err(format!(
            "`optional-permissions` names more than {MAX_OPTIONAL} capabilities"
        ));
    }
    let entry = |(capability, reason): (&String, &toml::Value)| {
        let reason = reason.as_str().map(str::trim).filter(|r| !r.is_empty());
        Ok((capability.clone(), reason.ok_or(wrong)?.to_owned()))
    };
    entries.iter().map(entry).collect()
}

fn number(table: &toml::Table, key: &str) -> Result<Option<u32>, String> {
    match table.get(key) {
        None => Ok(None),
        Some(v) => v
            .as_integer()
            .and_then(|n| u32::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| format!("`{key}` must be a positive number")),
    }
}

/// Whether an id is valid: 1 to 64 of `a-z`, `0-9`, `_` and `-`.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Ids no plugin may have: a plugin's folder lies beside the layer's library, so it would be
/// one the server reads a plugin package from (its libraries, translations, data and resource
/// packs) or the layer's own id.
const RESERVED: [&str; 5] = ["native", "lang", "data", "assets", "wasm"];

/// Whether Windows keeps the name for a device.
fn device(id: &str) -> bool {
    let number = id.strip_prefix("com").or_else(|| id.strip_prefix("lpt"));
    ["con", "prn", "aux", "nul"].contains(&id)
        || number.is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
}

/// Checks that a plugin may have the id: a valid one ([`valid_id`]) that is not reserved.
///
/// # Errors
/// Why not, and what to do.
pub fn check_id(id: &str) -> Result<(), String> {
    if !valid_id(id) {
        return Err(format!(
            "`id` \"{id}\" must be 1 to 64 of a-z, 0-9, _ and -"
        ));
    }
    if RESERVED.contains(&id) || device(id) {
        return Err(format!(
            "`id` \"{id}\" is reserved: the server or the system uses a folder of that name; \
             pack the plugin with another id and give its folder the same name"
        ));
    }
    Ok(())
}

/// The keys of a manifest.
pub const KEYS: [&str; 15] = [
    "id",
    "name",
    "version",
    "authors",
    "description",
    "website",
    "api",
    "permissions",
    "optional-permissions",
    "memory",
    "deadline",
    "threading",
    "cancel-on-crash",
    "late-events",
    "separate-values",
];

impl Manifest {
    /// Parses a manifest.
    ///
    /// # Errors
    /// Invalid TOML, an invalid id, or a field of the wrong type.
    pub fn parse(text: &str) -> Result<Manifest, String> {
        let table = table(text)?;
        let id = string(&table, "id");
        check_id(&id)?;
        let mut api = BTreeMap::new();
        if let Some(t) = table.get("api").and_then(toml::Value::as_table) {
            for (name, v) in t {
                let minor = v
                    .as_integer()
                    .and_then(|n| u16::try_from(n).ok())
                    .ok_or_else(|| format!("`api.{name}` must be a minor version"))?;
                api.insert(name.clone(), minor);
            }
        }
        let threading = match table.get("threading").and_then(toml::Value::as_str) {
            None | Some("shared") => Threading::Shared,
            Some("per-owner") => Threading::PerOwner,
            Some(other) => {
                return Err(format!(
                    "`threading` \"{other}\" must be \"shared\" or \"per-owner\""
                ));
            }
        };
        let separate_values = match table.get("separate-values") {
            None => false,
            Some(v) => v
                .as_bool()
                .ok_or("`separate-values` must be true or false")?,
        };
        let name = string(&table, "name");
        Ok(Manifest {
            name: if name.is_empty() { id.clone() } else { name },
            id,
            version: string(&table, "version"),
            authors: strings(&table, "authors"),
            description: string(&table, "description"),
            website: string(&table, "website"),
            api,
            permissions: strings(&table, "permissions"),
            optional_permissions: optional(&table)?,
            memory_mib: number(&table, "memory")?,
            deadline_ms: number(&table, "deadline")?,
            threading,
            cancel_on_crash: strings(&table, "cancel-on-crash"),
            late_events: strings(&table, "late-events"),
            separate_values,
        })
    }

    /// The keys of the manifest `text` that mean nothing, such as misspelled ones; [`parse`]
    /// leaves them out.
    ///
    /// [`parse`]: Manifest::parse
    pub fn unknown_keys(text: &str) -> Vec<String> {
        let known = |key: &String| KEYS.contains(&key.as_str());
        table(text)
            .map(|t| t.into_iter().map(|(key, _)| key))
            .into_iter()
            .flatten()
            .filter(|key| !known(key))
            .collect()
    }

    /// The manifest as TOML.
    pub fn to_toml(&self) -> String {
        let mut out = String::new();
        let quote = |s: &str| toml::Value::String(s.to_owned()).to_string();
        let list = |v: &[String]| {
            format!(
                "[{}]",
                v.iter().map(|s| quote(s)).collect::<Vec<_>>().join(", ")
            )
        };
        let _ = writeln!(out, "id = {}", quote(&self.id));
        let _ = writeln!(out, "name = {}", quote(&self.name));
        let _ = writeln!(out, "version = {}", quote(&self.version));
        let _ = writeln!(out, "authors = {}", list(&self.authors));
        let _ = writeln!(out, "description = {}", quote(&self.description));
        let _ = writeln!(out, "website = {}", quote(&self.website));
        let _ = writeln!(out, "permissions = {}", list(&self.permissions));
        if let Some(m) = self.memory_mib {
            let _ = writeln!(out, "memory = {m}");
        }
        if let Some(d) = self.deadline_ms {
            let _ = writeln!(out, "deadline = {d}");
        }
        if self.threading == Threading::PerOwner {
            let _ = writeln!(out, "threading = \"per-owner\"");
        }
        if !self.cancel_on_crash.is_empty() {
            let _ = writeln!(out, "cancel-on-crash = {}", list(&self.cancel_on_crash));
        }
        if !self.late_events.is_empty() {
            let _ = writeln!(out, "late-events = {}", list(&self.late_events));
        }
        if self.separate_values {
            let _ = writeln!(out, "separate-values = true");
        }
        if !self.optional_permissions.is_empty() {
            let _ = writeln!(out, "\n[optional-permissions]");
            for (capability, reason) in &self.optional_permissions {
                let _ = writeln!(out, "{} = {}", quote(capability), quote(reason));
            }
        }
        let _ = writeln!(out, "\n[api]");
        for (name, minor) in &self.api {
            let _ = writeln!(out, "{} = {minor}", quote(name));
        }
        out
    }
}

/// What a component holds: its manifest (if packed) and its imports.
#[derive(Debug, Default)]
pub struct Component {
    /// The manifest, if the component has one.
    pub manifest: Option<Result<Manifest, String>>,
    /// The names of its instance imports, e.g. `soulshale:players/api@2.3.0`.
    pub imports: Vec<String>,
    /// Its language files: locale and JSON, in the order of the component.
    pub lang: Vec<(String, Vec<u8>)>,
    /// The byte range of each manifest section (header included).
    sections: Vec<std::ops::Range<usize>>,
    /// The byte range of each language section (header included).
    lang_sections: Vec<std::ops::Range<usize>>,
}

/// The byte range of a custom section with its header.
fn section_range(range: std::ops::Range<u64>) -> std::ops::Range<usize> {
    let (start, end) = (
        usize::try_from(range.start).unwrap_or(usize::MAX),
        usize::try_from(range.end).unwrap_or(usize::MAX),
    );
    let header = 1 + leb_len(end.saturating_sub(start));
    start.saturating_sub(header)..end
}

/// The length of an unsigned LEB128 number.
fn leb_len(mut n: usize) -> usize {
    let mut len = 1;
    while n >= 0x80 {
        n >>= 7;
        len += 1;
    }
    len
}

fn leb(mut n: usize, out: &mut Vec<u8>) {
    loop {
        let byte = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// Reads a component's manifest and imports.
///
/// # Errors
/// Not a component, or a malformed one.
pub fn read(bytes: &[u8]) -> Result<Component, String> {
    let mut component = Component::default();
    let mut depth = 0usize;
    let mut is_component = false;
    for payload in wasmparser::Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| format!("{e}"))?;
        match payload {
            wasmparser::Payload::Version { encoding, .. } => {
                if depth == 0 {
                    is_component = encoding == wasmparser::Encoding::Component;
                }
                depth += 1;
            }
            wasmparser::Payload::End(_) => depth = depth.saturating_sub(1),
            wasmparser::Payload::ComponentImportSection(reader) if depth == 1 => {
                for import in reader {
                    let import = import.map_err(|e| format!("{e}"))?;
                    component.imports.push(import.name.name.to_owned());
                }
            }
            wasmparser::Payload::CustomSection(reader)
                if depth == 1 && reader.name() == SECTION =>
            {
                component.sections.push(section_range(reader.range()));
                let text = String::from_utf8_lossy(reader.data()).into_owned();
                component.manifest = Some(Manifest::parse(&text).map(|mut m| {
                    let retired = |c: &String| RETIRED.contains(&c.as_str());
                    m.permissions.retain(|c| !retired(c));
                    m.optional_permissions.retain(|c, _| !retired(c));
                    m
                }));
            }
            wasmparser::Payload::CustomSection(reader)
                if depth == 1 && reader.name().starts_with(LANG_SECTION) =>
            {
                component.lang_sections.push(section_range(reader.range()));
                let locale = reader.name().trim_start_matches(LANG_SECTION).to_owned();
                component.lang.push((locale, reader.data().to_vec()));
            }
            _ => {}
        }
    }
    if !is_component {
        return Err("not a WebAssembly component (build for wasm32-wasip2)".to_owned());
    }
    Ok(component)
}

/// The component with `manifest` as its manifest section (an old one replaced).
///
/// # Errors
/// Not a component.
pub fn write(bytes: &[u8], manifest: &Manifest) -> Result<Vec<u8>, String> {
    write_with(bytes, manifest, None)
}

/// [`write`], and with `lang` (locale and JSON) as the language files when given (the old ones
/// replaced); `None` keeps them.
///
/// # Errors
/// Not a component, or an invalid locale or a file beyond [`MAX_LANG_BYTES`].
pub fn write_with(
    bytes: &[u8],
    manifest: &Manifest,
    lang: Option<&[(String, Vec<u8>)]>,
) -> Result<Vec<u8>, String> {
    let component = read(bytes)?;
    for (locale, json) in lang.unwrap_or_default() {
        if !valid_locale(locale) {
            return Err(format!("lang/{locale}.json: {locale:?} is no locale"));
        }
        if json.len() > MAX_LANG_BYTES {
            return Err(format!("lang/{locale}.json is larger than 4 MiB"));
        }
    }
    let mut drop: Vec<&std::ops::Range<usize>> = component.sections.iter().collect();
    if lang.is_some() {
        drop.extend(&component.lang_sections);
    }
    drop.sort_by_key(|r| r.start);
    let mut out = Vec::with_capacity(bytes.len() + 1024);
    let mut at = 0;
    for range in drop {
        out.extend_from_slice(&bytes[at..range.start]);
        at = range.end;
    }
    out.extend_from_slice(&bytes[at..]);
    section(SECTION, manifest.to_toml().as_bytes(), &mut out);
    for (locale, json) in lang.unwrap_or_default() {
        section(&format!("{LANG_SECTION}{locale}"), json, &mut out);
    }
    Ok(out)
}

/// Appends a custom section.
fn section(name: &str, data: &[u8], out: &mut Vec<u8>) {
    let mut body = Vec::with_capacity(name.len() + data.len() + 5);
    leb(name.len(), &mut body);
    body.extend_from_slice(name.as_bytes());
    body.extend_from_slice(data);
    out.push(0);
    leb(body.len(), out);
    out.extend_from_slice(&body);
}

/// Whether `locale` names a locale the server takes (`en_us`, `ru`).
pub fn valid_locale(locale: &str) -> bool {
    !locale.is_empty()
        && locale.len() <= 32
        && locale
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The interface (`soulshale.players`) and minor of an import name
/// (`soulshale:players/api@2.3.0`); none for other imports (WASI, `soulshale:core`).
pub fn interface_of(import: &str) -> Option<(&'static str, u16)> {
    let (package, version) = import.split_once("/api@")?;
    let minor = version.split('.').nth(1)?.parse().ok()?;
    INTERFACES
        .iter()
        .find(|(_, p, _)| *p == package)
        .map(|(name, _, _)| (*name, minor))
}

/// The minimum minor of each interface the imports name.
pub fn api(imports: &[String]) -> BTreeMap<String, u16> {
    imports
        .iter()
        .filter_map(|i| interface_of(i))
        .map(|(name, minor)| (name.to_owned(), minor))
        .collect()
}

/// The capability of a function.
pub fn capability(interface: &str, function: &str) -> Option<&'static str> {
    CAPABILITIES
        .iter()
        .find(|(i, f, _, _)| *i == interface && *f == function)
        .map(|(_, _, cap, _)| *cap)
}

/// Whether a capability is dangerous (never granted automatically).
pub fn dangerous(capability: &str) -> bool {
    let listed = |(_, _, cap, d): &(&str, &str, &str, bool)| *d && *cap == capability;
    called(capability).is_some() || capability.starts_with(READ) || CAPABILITIES.iter().any(listed)
}

/// Whether a capability exists.
pub fn known(capability: &str) -> bool {
    capability == STORAGE
        || called(capability).is_some()
        || read_folder(capability).is_some()
        || CAPABILITIES.iter().any(|(_, _, cap, _)| *cap == capability)
}

/// Every safe capability of the interfaces `api` names, and `storage`. Without those that came
/// after the minor `api` names: the plugin cannot call their functions, and a server of that minor
/// does not know them.
pub fn safe_capabilities(api: &BTreeMap<String, u16>) -> Vec<String> {
    let mut out: Vec<String> = CAPABILITIES
        .iter()
        .filter(|(i, _, cap, d)| {
            let newer = |minor| {
                NEWER
                    .iter()
                    .any(|(n, c, m)| n == i && c == cap && *m > minor)
            };
            !d && api.get(*i).is_some_and(|minor| !newer(*minor))
        })
        .map(|(_, _, cap, _)| (*cap).to_owned())
        .collect();
    out.push(STORAGE.to_owned());
    out.sort();
    out.dedup();
    out
}

/// The functions of a capability, as `interface.function`.
pub fn functions_of(capability: &str) -> Vec<String> {
    CAPABILITIES
        .iter()
        .filter(|(_, _, cap, _)| *cap == capability)
        .map(|(i, f, _, _)| format!("{}.{f}", i.trim_start_matches("soulshale.")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_to_read_has_a_plain_name() {
        let folder = |name: &str| known(&format!("{READ}{name}"));
        for name in ["WorldGuard", "world-edit_2.0+x", "a", "wasmer"] {
            assert!(folder(name), "{name}");
        }
        for name in [
            "",
            ".",
            "..",
            "...",
            "../wasm",
            "..\\wasm",
            "a/b",
            "a\\b",
            "/etc",
            "C:",
            "C:\\",
            "wasm",
            "WASM",
            "Wasm",
            "wasm.",
            "wasm ",
            " wasm",
            "wasm.d",
            "openbukkit",
            "OpenBukkit",
            "bukkit",
            "wa\u{17f}m",
            "wasm::$DATA",
            "WASM~1",
            ".hidden",
            "a\0",
            "a\n",
            "a b",
            "ä",
            "nul",
            "CON.txt",
            "lpt1",
            "*",
            "%2e%2e",
        ] {
            assert!(!folder(name), "{name:?}");
            // Nobody gets it without the owner either.
            assert!(dangerous(&format!("{READ}{name}")), "{name:?}");
            assert!(no_folder(&format!("{READ}{name}")).is_some(), "{name:?}");
        }
        assert!(!folder(&"a".repeat(65)));
        assert!(!known("files.read") && no_folder("files.reader").is_none());
    }

    #[test]
    fn a_plugin_requests_no_capability_newer_than_its_interfaces() {
        let safe = |minor| safe_capabilities(&BTreeMap::from([("soulshale.ai".to_owned(), minor)]));
        // `ai` came with `prepared_goals` of 1.2.
        assert_eq!(safe(1), ["ai.read", "ai.write", STORAGE]);
        assert_eq!(safe(2), ["ai", "ai.read", "ai.write", STORAGE]);
        // Never one of a minor the interface does not have: no plugin could request it.
        for (interface, capability, minor) in NEWER {
            let newest = INTERFACES.iter().find(|(i, _, _)| i == interface);
            assert!(
                newest.is_none_or(|(_, _, newest)| minor <= newest),
                "{interface} {capability} {minor}"
            );
        }
    }
}
