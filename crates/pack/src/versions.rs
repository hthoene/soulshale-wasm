//! The SDK and the guest adapter that belong together.
//!
//! A server release names the release of the WebAssembly layer it installs. Its SDK and the guest
//! adapter of that layer are on crates.io, both on the same version of the ABI. A plugin built with
//! exactly this pair runs on that server and on newer ones, natively and as WebAssembly. An SDK newer
//! than the adapter asks for interfaces the adapter does not have, and the plugin does not load.
//!
//! The adapters of older layers are not on crates.io: there both come from git, the SDK from the
//! commit the layer was built with.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::cargo::{Package, Packages};

/// The repository of the server and its SDK.
const SERVER: &str = "https://github.com/hthoene/soulshale";
/// This repository.
const LAYER: &str = "https://github.com/hthoene/soulshale-wasm";

/// Where the SDK and the guest adapter come from.
#[derive(Debug)]
pub struct Pair {
    /// The server release, or the checkout.
    pub from: String,
    /// The value of the SDK's dependency.
    pub sdk: String,
    /// The value of the guest adapter's dependency.
    pub guest: String,
    /// The release of a layer from before crates.io, which may lack calls between plugins.
    pub old_layer: Option<String>,
}

impl Pair {
    /// Whether plugins can offer functions to each other with this pair.
    pub fn has_calls(&self) -> Result<bool, String> {
        self.old_layer.as_ref().map_or(Ok(true), |layer| {
            Ok(file_of(LAYER, layer, "wit/guest.wit")?.contains("soulshale:interop"))
        })
    }

    /// The dependency lines of `Cargo.toml`.
    pub fn lines(&self) -> String {
        format!(
            "[dependencies]\nsoulshale-plugin = {}\n\n[target.'cfg(target_arch = \"wasm32\")'.dependencies]\nsoulshale-wasm-guest = {}\n",
            self.sdk, self.guest
        )
    }
}

fn git(args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .output()
        .map_err(|e| format!("cannot run git: {e}; install it from https://git-scm.com"))?;
    if !out.status.success() {
        return Err(format!(
            "git {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Reads one file of a tag of a repository.
fn file_of(repository: &str, tag: &str, file: &str) -> Result<String, String> {
    let dir = std::env::temp_dir().join(format!("soulshale-wasm-git-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.to_string_lossy();
    let text = git(&[
        "-c",
        "advice.detachedHead=false",
        "clone",
        "--quiet",
        "--depth=1",
        "--filter=blob:none",
        "--no-checkout",
        "--branch",
        tag,
        "--",
        repository,
        &path,
    ])
    .and_then(|_| git(&["-C", &path, "show", &format!("HEAD:{file}")]));
    let _ = std::fs::remove_dir_all(&dir);
    text.map_err(|e| format!("{repository} {tag}: {e}"))
}

/// The order of a release tag (`v0.1.0-beta.37+mc26.4.1`); none for other tags.
fn order(tag: &str) -> Option<(Vec<u32>, bool, String, u32)> {
    let version = tag.strip_prefix('v')?;
    let version = version.split('+').next()?;
    let (numbers, pre) = version.split_once('-').unwrap_or((version, ""));
    let numbers: Vec<u32> = numbers
        .split('.')
        .map(|n| n.parse().ok())
        .collect::<Option<_>>()?;
    let (word, number) = pre.split_once('.').unwrap_or((pre, "0"));
    Some((
        numbers,
        pre.is_empty(),
        word.to_owned(),
        number.parse().ok()?,
    ))
}

/// The newest release tag in the output of `git ls-remote --tags`.
fn newest(tags: &str) -> Option<&str> {
    tags.lines()
        .filter_map(|l| l.split_once("refs/tags/").map(|(_, tag)| tag))
        .filter(|t| !t.ends_with("^{}"))
        .filter_map(|t| order(t).map(|o| (o, t)))
        .max()
        .map(|(_, t)| t)
}

/// The commit a workspace's `Cargo.toml` pins the SDK to.
fn sdk_commit(workspace: &str) -> Option<String> {
    let table: toml::Table = workspace.parse().ok()?;
    let sdk = table
        .get("workspace")?
        .get("dependencies")?
        .get("soulshale-plugin")?;
    sdk.get("rev")?.as_str().map(str::to_owned)
}

fn sdk_at(commit: &str) -> String {
    format!("{{ git = \"{SERVER}\", rev = \"{commit}\" }}")
}

/// The value of the dependency on exactly `version` from crates.io. Exactly, as only the two of one
/// release fit; a library that asks for `soulshale-plugin = "2"` shares the plugin's SDK.
fn on_crates_io(version: &str) -> String {
    format!("\"={version}\"")
}

/// Whether the package with this `Cargo.toml` is on crates.io.
fn is_published(manifest: &str) -> bool {
    manifest.parse::<toml::Table>().is_ok_and(|t| {
        t.get("package")
            .is_some_and(|p| p.get("publish").and_then(toml::Value::as_bool) != Some(false))
    })
}

/// The version in a package's `Cargo.toml`.
fn package_version(manifest: &str) -> Option<String> {
    let table: toml::Table = manifest.parse().ok()?;
    let version = table.get("package")?.get("version")?;
    version.as_str().map(str::to_owned)
}

/// The pair of a server release (`tag`; the newest without one).
pub fn released(tag: Option<&str>) -> Result<Pair, String> {
    let tag = match tag {
        Some(tag) => tag.to_owned(),
        None => {
            let tags = git(&["ls-remote", "--tags", SERVER, "v*"])?;
            newest(&tags)
                .ok_or_else(|| format!("{SERVER} has no release"))?
                .to_owned()
        }
    };
    let pin = file_of(SERVER, &tag, "crates/soulshale-plugin-bridge/wasm.txt")?;
    let layer = pin
        .lines()
        .find_map(|l| l.strip_prefix("version "))
        .ok_or_else(|| format!("Soulshale {tag} installs no release of the WebAssembly layer"))?;
    let version = layer.trim();
    let layer = format!("v{version}");
    if is_published(&file_of(LAYER, &layer, "crates/guest/Cargo.toml")?) {
        let sdk = package_version(&file_of(
            SERVER,
            &tag,
            "crates/soulshale-plugin/Cargo.toml",
        )?)
        .ok_or_else(|| format!("Soulshale {tag} names no version of the SDK"))?;
        return Ok(Pair {
            from: format!("Soulshale {tag}"),
            sdk: on_crates_io(&sdk),
            guest: on_crates_io(version),
            old_layer: None,
        });
    }
    let commit = sdk_commit(&file_of(LAYER, &layer, "Cargo.toml")?)
        .ok_or_else(|| format!("the WebAssembly layer {layer} names no commit of the SDK"))?;
    Ok(Pair {
        from: format!("Soulshale {tag}"),
        sdk: sdk_at(&commit),
        guest: format!("{{ git = \"{LAYER}\", tag = \"{layer}\" }}"),
        old_layer: Some(layer),
    })
}

/// The pair of a checkout of this repository, for a layer built from it.
pub fn checkout(dir: &Path) -> Result<Pair, String> {
    let manifest = dir.join("Cargo.toml");
    let text =
        std::fs::read_to_string(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let commit = sdk_commit(&text)
        .ok_or_else(|| format!("{} is no checkout of soulshale-wasm", dir.display()))?;
    let guest = std::path::absolute(dir.join("crates/guest"))
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let guest = toml::Value::String(guest.to_string_lossy().into_owned());
    Ok(Pair {
        from: format!("the checkout {}", dir.display()),
        sdk: sdk_at(&commit),
        guest: format!("{{ path = {guest} }}"),
        old_layer: None,
    })
}

/// The versions in the ABI's source: the ABI's own minor as `ABI`, and each interface's
/// `(major, minor)` by its name.
fn versions(source: &Path) -> BTreeMap<String, (u16, u16)> {
    let mut out = BTreeMap::new();
    let mut folders = vec![source.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path: PathBuf = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if let Ok(text) = std::fs::read_to_string(&path) {
                out.extend(text.lines().filter_map(version));
            }
        }
    }
    out
}

/// `pub interface Players = "soulshale.players" (1, 26), ...` or `pub const ABI_MINOR: u16 = 3;`.
fn version(line: &str) -> Option<(String, (u16, u16))> {
    let line = line.trim();
    if let Some(minor) = line.strip_prefix("pub const ABI_MINOR: u16 = ") {
        return Some((
            "ABI".to_owned(),
            (0, minor.trim_end_matches(';').parse().ok()?),
        ));
    }
    let mut parts = line.strip_prefix("pub interface ")?.split('"').skip(1);
    let name = parts.next()?;
    let (version, _) = parts.next()?.trim().strip_prefix('(')?.split_once(')')?;
    let (major, minor) = version.split_once(',')?;
    Some((
        name.to_owned(),
        (major.trim().parse().ok()?, minor.trim().parse().ok()?),
    ))
}

/// What the SDK needs that the guest adapter does not have.
fn lacking(
    sdk: &BTreeMap<String, (u16, u16)>,
    guest: &BTreeMap<String, (u16, u16)>,
) -> Vec<String> {
    sdk.iter()
        .filter_map(|(name, (major, minor))| match guest.get(name) {
            Some((m, has)) if m == major && has >= minor => None,
            Some((m, has)) => Some(format!(
                "{name}: the SDK needs {major}.{minor}, the adapter has {m}.{has}"
            )),
            None => Some(format!("{name}: the adapter does not have it")),
        })
        .collect()
}

/// Checks that the project has the guest adapter and that it fits the SDK.
pub fn check(packages: &Packages) -> Result<(), String> {
    let direct = |name: &str| {
        let plugin = packages.plugin()?;
        plugin
            .needs
            .iter()
            .filter_map(|id| packages.all.get(id))
            .find(|p| p.name == name)
    };
    let guest = direct("soulshale-wasm-guest").ok_or(
        "the project does not depend on soulshale-wasm-guest, which makes a WebAssembly plugin of \
         it. Run `soulshale-wasm versions` and put the lines it prints into Cargo.toml, and add \
         this to src/lib.rs:\n\n#[cfg(target_arch = \"wasm32\")]\nuse soulshale_wasm_guest as _;",
    )?;
    let sdk = direct("soulshale-plugin")
        .ok_or("the project does not depend on soulshale-plugin, the SDK")?;
    let abi = |of: &Package| {
        of.needs
            .iter()
            .find(|id| {
                packages
                    .all
                    .get(*id)
                    .is_some_and(|p| p.name == "soulshale-abi")
            })
            .cloned()
    };
    let (of_sdk, of_guest) = (abi(sdk), abi(guest));
    if of_sdk == of_guest {
        return Ok(());
    }
    let read = |id: Option<String>| {
        id.and_then(|id| packages.all.get(&id))
            .map(|p| versions(&p.dir.join("src")))
            .unwrap_or_default()
    };
    let lacking = lacking(&read(of_sdk), &read(of_guest));
    if lacking.is_empty() {
        return Ok(());
    }
    Err(format!(
        "soulshale-plugin {} and soulshale-wasm-guest {} in Cargo.toml do not match, the plugin \
         would not load:\n  {}\nRun `soulshale-wasm versions` and put the lines it prints into \
         Cargo.toml.",
        sdk.version,
        guest.version,
        lacking.join("\n  ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_release_counts_not_the_newest_tag() {
        let tags = "a\trefs/tags/v0.1.0-beta.9+mc26.4\nb\trefs/tags/v0.1.0-beta.37+mc26.4.1\n\
                    c\trefs/tags/v0.1.0-beta.37+mc26.4.1^{}\nd\trefs/tags/voice-1\n\
                    e\trefs/tags/v0.1.0-alpha.90+mc26.4\n";
        assert_eq!(newest(tags), Some("v0.1.0-beta.37+mc26.4.1"));
        let stable = format!("{tags}f\trefs/tags/v0.1.0+mc26.4.1\n");
        assert_eq!(newest(&stable), Some("v0.1.0+mc26.4.1"));
    }

    #[test]
    fn an_adapter_with_publish_false_is_not_on_crates_io() {
        let package = "[package]\nname = \"soulshale-wasm-guest\"\nversion = \"0.1.4\"\n";
        assert!(is_published(package));
        assert!(!is_published(&format!("{package}publish = false\n")));
        assert_eq!(
            package_version(package).map(|v| on_crates_io(&v)),
            Some("\"=0.1.4\"".to_owned())
        );
    }

    #[test]
    fn an_adapter_older_than_the_sdk_does_not_match() {
        let abi = |blocks: u16| -> BTreeMap<String, (u16, u16)> {
            format!(
                "pub const ABI_MINOR: u16 = 3;\n    pub interface Blocks = \"soulshale.blocks\" (1, {blocks}), export soulshale_blocks {{\n"
            )
            .lines()
            .filter_map(version)
            .collect()
        };
        assert_eq!(abi(14).len(), 2);
        assert_eq!(lacking(&abi(14), &abi(15)), Vec::<String>::new());
        assert_eq!(
            lacking(&abi(15), &abi(14)),
            ["soulshale.blocks: the SDK needs 1.15, the adapter has 1.14"]
        );
    }
}
