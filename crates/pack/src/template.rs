//! `soulshale-wasm new --template`: a project from somebody else's starter project.
//!
//! A template is a plugin project whose names are placeholders. They are valid names for Cargo,
//! Rust and the server, so the template itself builds. All files are read before the first one is
//! written, and nothing of the template is run.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use crate::new::{File, words};
use crate::versions::{self, Pair};

/// At the end of a dependency's line in `Cargo.toml`: its version becomes the SDK's.
const SDK: &str = "# __plugin_sdk__";
/// The same for the guest adapter.
const GUEST: &str = "# __plugin_guest__";
/// What a dependency says about where it comes from; everything else in its line stays.
const ORIGIN: [&str; 8] = [
    "version",
    "git",
    "rev",
    "tag",
    "branch",
    "path",
    "registry",
    "workspace",
];

/// The files of the template `from`: a folder, or a git address with an optional `#<branch or tag>`.
pub fn read(from: &str) -> Result<Vec<File>, String> {
    let folder = Path::new(from);
    let files = if folder.is_dir() {
        files_of(folder)?
    } else {
        let (address, branch) = match from.rsplit_once('#') {
            Some((address, branch)) => (address, Some(branch)),
            None => (from, None),
        };
        if address.is_empty() || branch == Some("") {
            return Err(format!(
                "--template {from}: name a folder or <git address>#<branch or tag>"
            ));
        }
        let dir =
            std::env::temp_dir().join(format!("soulshale-wasm-template-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.to_string_lossy();
        let branch = branch.map(|b| format!("--branch={b}"));
        let mut args = vec!["clone", "--quiet", "--depth=1"];
        args.extend(branch.as_deref());
        // After `--` nothing is an option.
        args.extend(["--", address, &path]);
        let files = versions::git(&args)
            .map_err(|e| {
                format!("the template {from} is no folder here, and git cannot fetch it: {e}")
            })
            .and_then(|_| files_of(&dir));
        let _ = std::fs::remove_dir_all(&dir);
        files?
    };
    if files.is_empty() {
        return Err(format!("the template {from} has no files"));
    }
    Ok(files)
}

fn files_of(root: &Path) -> Result<Vec<File>, String> {
    let error = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
    let root = root.canonicalize().map_err(|e| error(root, e))?;
    let mut files = Vec::new();
    let mut folders = vec![root.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).map_err(|e| error(&folder, e))? {
            let entry = entry.map_err(|e| error(&folder, e))?;
            let path = entry.path();
            let name = entry.file_name();
            // The history, and what `soulshale-wasm build` writes.
            if is_git(&name) || (folder == root && (name == "target" || name == "dist")) {
                continue;
            }
            let kind = entry.file_type().map_err(|e| error(&path, e))?;
            if kind.is_dir() {
                folders.push(path);
                continue;
            }
            if kind.is_symlink() {
                check_link(&root, &path)?;
            } else if !kind.is_file() {
                return Err(format!("{} is no file and no folder", path.display()));
            }
            let relative = path.strip_prefix(&root).unwrap_or(&path);
            files.push(File {
                path: relative.to_owned(),
                bytes: std::fs::read(&path).map_err(|e| error(&path, e))?,
                program: is_program(&path),
            });
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

fn is_git(name: &std::ffi::OsStr) -> bool {
    name.eq_ignore_ascii_case(".git")
}

/// A link may only stand for a file of the template: anything else could bring private files of
/// this computer into the project.
fn check_link(root: &Path, link: &Path) -> Result<(), String> {
    let inside = link.canonicalize().is_ok_and(|target| {
        target.is_file()
            && target.strip_prefix(root).is_ok_and(|t| {
                !t.components()
                    .any(|c| matches!(c, Component::Normal(name) if is_git(name)))
            })
    });
    if inside {
        return Ok(());
    }
    Err(format!(
        "the template's {} is a link that does not lead to a file of the template; nothing was \
         created",
        link.strip_prefix(root).unwrap_or(link).display()
    ))
}

#[cfg(unix)]
fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(_: &Path) -> bool {
    false
}

/// What was filled in.
#[derive(Debug, Default)]
pub struct Filled {
    /// The release of the SDK and the guest adapter; none when the template names its own versions.
    pub from: Option<String>,
    /// Placeholders that mean nothing, each with its file.
    pub unknown: BTreeSet<String>,
    /// Whether the template has a place for the plugin's id.
    pub id: bool,
}

/// Fills in the placeholders of all files, in their names too. `pair` is only asked for when the
/// template has a place for the versions.
pub fn fill(
    files: &mut [File],
    id: &str,
    pair: impl FnOnce() -> Result<Pair, String>,
) -> Result<Filled, String> {
    let mut filled = Filled::default();
    let wants_pair = files.iter().any(|f| {
        is_manifest(f)
            && std::str::from_utf8(&f.bytes).is_ok_and(|t| t.lines().any(|l| marker(l).is_some()))
    });
    let pair = if wants_pair { Some(pair()?) } else { None };
    let words = words(id);
    let names = [
        ("__plugin_id__", id.to_owned()),
        ("__plugin_name__", words.join(" ")),
        ("__plugin_crate__", id.replace('-', "_")),
        ("__PluginType__", words.concat()),
    ];
    let mut fill = |text: &str, file: &str| {
        filled.id |= text.contains(names[0].0);
        let text = names
            .iter()
            .fold(text.to_owned(), |t, (from, to)| t.replace(from, to));
        let left = unknown(&text).map(|p| format!("{p} in {file}"));
        filled.unknown.extend(left);
        text
    };
    for file in files {
        let shown = file.path.display().to_string();
        if let Some(path) = file.path.to_str() {
            file.path = PathBuf::from(fill(path, &shown));
        }
        let manifest = is_manifest(file);
        let Ok(text) = std::str::from_utf8(&file.bytes) else {
            continue;
        };
        let text = match &pair {
            Some(pair) if manifest => {
                with_versions(text, pair).map_err(|e| format!("the template's {shown}: {e}"))?
            }
            _ => text.to_owned(),
        };
        file.bytes = fill(&text, &shown).into_bytes();
    }
    filled.from = pair.map(|p| p.from);
    Ok(filled)
}

fn is_manifest(file: &File) -> bool {
    file.path.file_name().is_some_and(|n| n == "Cargo.toml")
}

/// The placeholders in `text`: `__plugin_…__` and `__Plugin…__`.
fn unknown(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices("__").filter_map(|(at, _)| {
        let rest = &text[at + 2..];
        if !rest.starts_with("plugin_") && !rest.starts_with("Plugin") {
            return None;
        }
        let end = rest.find("__")?;
        rest[..end]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
            .then(|| &text[at..at + end + 4])
    })
}

/// The dependency of a line that ends with a marker, and the marker.
fn marker(line: &str) -> Option<(&str, &'static str)> {
    [SDK, GUEST]
        .into_iter()
        .find_map(|m| Some((line.trim_end().strip_suffix(m)?, m)))
}

/// `Cargo.toml` with the versions of `pair` in the marked lines.
fn with_versions(text: &str, pair: &Pair) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        match marker(line) {
            Some((dependency, mark)) => {
                let value = if mark == SDK { &pair.sdk } else { &pair.guest };
                let new = with_version(dependency, value).ok_or_else(|| {
                    format!(
                        "`{mark}` must follow a whole dependency on one line, such as \
                         `soulshale-plugin = \"2\" {SDK}`"
                    )
                })?;
                out.push_str(&new);
                out.push('\n');
            }
            None => out.push_str(line),
        }
    }
    Ok(out)
}

/// The dependency `line` with the version or the source `value`; its features and the like stay.
fn with_version(line: &str, value: &str) -> Option<String> {
    let table: toml::Table = line.parse().ok()?;
    let (name, old) = table.into_iter().next()?;
    if ORIGIN.contains(&name.as_str()) {
        return None;
    }
    let mut kept = match old {
        toml::Value::String(_) => toml::Table::new(),
        toml::Value::Table(table) => table,
        _ => return None,
    };
    kept.retain(|key, _| !ORIGIN.contains(&key));
    if kept.is_empty() {
        return Some(format!("{name} = {value}"));
    }
    match format!("v = {value}")
        .parse::<toml::Table>()
        .ok()?
        .remove("v")?
    {
        toml::Value::Table(origin) => kept.extend(origin),
        version => {
            kept.insert("version".to_owned(), version);
        }
    }
    Some(format!("{name} = {}", toml::Value::Table(kept)))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(test: &str, files: &[(&str, &str)]) -> Folder {
            let dir = std::env::temp_dir().join(format!("soulshale-{test}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            for (name, text) in files {
                let file = dir.join("template").join(name);
                std::fs::create_dir_all(file.parent().unwrap_or(&dir))
                    .unwrap_or_else(|e| panic!("{e}"));
                std::fs::write(file, text).unwrap_or_else(|e| panic!("{e}"));
            }
            Folder(dir)
        }

        fn create(&self) -> Result<(), String> {
            let template = self.0.join("template").to_string_lossy().into_owned();
            let pair = Pair {
                from: "Soulshale v1".to_owned(),
                sdk: "\"=2.3.4\"".to_owned(),
                guest: "{ git = \"https://example.org\", tag = \"v1\" }".to_owned(),
                old_layer: None,
            };
            crate::new::new(&self.0.join("my-shop"), None, Some(&template), || Ok(pair))
        }

        fn text(&self, file: &str) -> String {
            std::fs::read_to_string(self.0.join("my-shop").join(file)).unwrap_or_default()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_template_gets_the_names_and_the_versions() {
        let cargo = "[package]\nname = \"__plugin_id__\"\n\n[dependencies]\nkit = \"1\"\n\
                     soulshale-plugin = { version = \"2\", features = [\"x\"] } # __plugin_sdk__\n\
                     soulshale-wasm-guest = \"0.1\" # __plugin_guest__\n";
        let code = "struct __PluginType__; // __plugin_name__, __plugin_crate__, __plugin_owner__";
        let folder = Folder::new(
            "template",
            &[
                ("Cargo.toml", cargo),
                ("src/__plugin_crate__.rs", code),
                (".git/config", "private"),
                ("target/big", "built"),
            ],
        );
        assert!(soulshale_wasm_manifest::check_id("__plugin_id__").is_ok());
        assert_eq!(folder.create(), Ok(()));
        let made: toml::Table = folder
            .text("Cargo.toml")
            .parse()
            .unwrap_or_else(|e| panic!("{e}"));
        let expected: toml::Table = "[package]\nname = \"my-shop\"\n[dependencies]\nkit = \"1\"\n\
             soulshale-plugin = { version = \"=2.3.4\", features = [\"x\"] }\n\
             soulshale-wasm-guest = { git = \"https://example.org\", tag = \"v1\" }\n"
            .parse()
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(made, expected);
        assert_eq!(
            folder.text("src/my_shop.rs"),
            "struct MyShop; // My Shop, my_shop, __plugin_owner__"
        );
        assert_eq!(
            unknown("__plugin_owner__ __init__ __plugin_x").collect::<Vec<_>>(),
            ["__plugin_owner__"]
        );
        assert!(!folder.0.join("my-shop/.git").exists());
        assert!(!folder.0.join("my-shop/target").exists());
        // The folder is not empty any more.
        assert!(folder.create().is_err_and(|e| e.contains("not empty")));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_template_is_refused() {
        let folder = Folder::new("template-link", &[("a.txt", "a"), ("../secret", "private")]);
        let link = |to: &str, name: &str| {
            std::os::unix::fs::symlink(to, folder.0.join("template").join(name))
                .unwrap_or_else(|e| panic!("{e}"));
        };
        link("../secret", "b.txt");
        let error = folder.create().err().unwrap_or_default();
        assert!(error.contains("b.txt is a link"), "{error}");
        assert!(!folder.0.join("my-shop").exists());
        std::fs::remove_file(folder.0.join("template/b.txt")).unwrap_or_else(|e| panic!("{e}"));
        link("a.txt", "b.txt");
        assert_eq!(folder.create(), Ok(()));
        assert_eq!(folder.text("b.txt"), "a");
    }
}
