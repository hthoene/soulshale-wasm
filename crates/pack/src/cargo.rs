//! Running Cargo for a plugin's project: its packages, and builds whose failing crate is known.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{BufRead, BufReader, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

/// The target of WebAssembly plugins.
pub const WASM: &str = "wasm32-wasip2";

/// A command that runs in the project, so that its `rust-toolchain.toml` counts.
fn tool(variable: &str, name: &str, project: &Path) -> Command {
    let mut command = Command::new(std::env::var_os(variable).unwrap_or_else(|| name.into()));
    command.current_dir(project);
    command
}

fn output(mut command: Command, what: &str) -> Result<String, String> {
    let out = command
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("cannot run {what}: {e}; install Rust from https://rustup.rs"))?;
    if !out.status.success() {
        return Err(format!("{what} failed"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The target of this system.
pub fn host(project: &Path) -> Result<String, String> {
    let mut command = tool("RUSTC", "rustc", project);
    command.arg("-vV");
    output(command, "rustc")?
        .lines()
        .find_map(|l| l.strip_prefix("host: "))
        .map(str::to_owned)
        .ok_or_else(|| "rustc does not name its host".to_owned())
}

/// Whether the toolchain of the project has the standard library of `target`.
pub fn has_target(project: &Path, target: &str) -> Result<bool, String> {
    let mut command = tool("RUSTC", "rustc", project);
    command.args(["--print", "target-libdir", "--target", target]);
    let dir = output(command, "rustc")?;
    Ok(Path::new(dir.trim()).is_dir())
}

/// A package of the build.
#[derive(Debug)]
pub struct Package {
    /// Its name.
    pub name: String,
    /// Its version.
    pub version: String,
    /// Where Cargo takes it from; none for a folder.
    pub source: Option<String>,
    /// The folder of its `Cargo.toml`.
    pub dir: PathBuf,
    /// The root file of its library.
    pub library: Option<PathBuf>,
    /// The ids of the packages it depends on, without development dependencies.
    pub needs: Vec<String>,
    /// Those of them that become part of the plugin: no build dependencies and no macros.
    pub links: Vec<String>,
}

impl Package {
    /// Its version and where it comes from.
    pub fn origin(&self) -> String {
        let from = match self.source.as_deref() {
            None => self.dir.display().to_string(),
            Some(s) if s.starts_with("registry+https://github.com/rust-lang/crates.io-index") => {
                "crates.io".to_owned()
            }
            Some(source) => {
                let source = source.split_once('+').map_or(source, |(_, url)| url);
                let (url, commit) = source.split_once('#').unwrap_or((source, ""));
                let url = url.split('?').next().unwrap_or(url);
                match commit.get(..12) {
                    Some(commit) => format!("{url}, commit {commit}"),
                    None => url.to_owned(),
                }
            }
        };
        format!("{} ({from})", self.version)
    }
}

/// The plugin's package and what it is built from for [`WASM`].
#[derive(Debug)]
pub struct Packages {
    /// The id of the plugin's package.
    pub root: String,
    /// Every package by its id.
    pub all: BTreeMap<String, Package>,
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn list<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

impl Packages {
    /// Reads them with `cargo metadata`.
    pub fn read(project: &Path) -> Result<Packages, String> {
        let mut command = tool("CARGO", "cargo", project);
        command.args([
            "metadata",
            "--format-version",
            "1",
            "--filter-platform",
            WASM,
        ]);
        Packages::parse(&output(command, "cargo metadata")?)
    }

    fn parse(json: &str) -> Result<Packages, String> {
        let metadata: Value =
            serde_json::from_str(json).map_err(|e| format!("cargo metadata: {e}"))?;
        let resolve = metadata.get("resolve").unwrap_or(&Value::Null);
        let root = text(resolve, "root").to_owned();
        if root.is_empty() {
            return Err(
                "Cargo.toml has no [package]: run this in the folder of the plugin itself"
                    .to_owned(),
            );
        }
        let mut all = BTreeMap::new();
        let mut macros = BTreeSet::new();
        for p in list(&metadata, "packages") {
            if list(p, "targets").any(|t| list(t, "kind").any(|k| k == "proc-macro")) {
                macros.insert(text(p, "id"));
            }
            let manifest = Path::new(text(p, "manifest_path"));
            let library = list(p, "targets").find(|t| {
                list(t, "kind").any(|k| {
                    matches!(
                        k.as_str(),
                        Some("lib" | "rlib" | "cdylib" | "dylib" | "staticlib")
                    )
                })
            });
            all.insert(
                text(p, "id").to_owned(),
                Package {
                    name: text(p, "name").to_owned(),
                    version: text(p, "version").to_owned(),
                    source: p.get("source").and_then(Value::as_str).map(str::to_owned),
                    dir: manifest.parent().unwrap_or(manifest).to_owned(),
                    library: library.map(|t| PathBuf::from(text(t, "src_path"))),
                    needs: Vec::new(),
                    links: Vec::new(),
                },
            );
        }
        for node in list(resolve, "nodes") {
            let Some(package) = all.get_mut(text(node, "id")) else {
                continue;
            };
            let needs = |without: &[&str]| {
                list(node, "deps")
                    .filter(|d| list(d, "dep_kinds").any(|k| !without.contains(&text(k, "kind"))))
                    .map(|d| text(d, "pkg").to_owned())
                    .collect::<Vec<_>>()
            };
            package.needs = needs(&["dev"]);
            package.links = needs(&["dev", "build"]);
            package.links.retain(|id| !macros.contains(id.as_str()));
        }
        Ok(Packages { root, all })
    }

    /// The plugin's package.
    pub fn plugin(&self) -> Option<&Package> {
        self.all.get(&self.root)
    }

    /// The names from the plugin to the nearest package `name`: who needs it.
    pub fn path_to(&self, name: &str) -> Option<Vec<&Package>> {
        self.paths(name, |p| &p.needs).into_iter().next()
    }

    /// The same for every package `name` that becomes part of the plugin, the nearest first.
    pub fn linked(&self, name: &str) -> Vec<Vec<&Package>> {
        self.paths(name, |p| &p.links)
    }

    fn paths(&self, name: &str, needs: impl Fn(&Package) -> &[String]) -> Vec<Vec<&Package>> {
        let mut paths = Vec::new();
        let mut from: BTreeMap<&str, &str> = BTreeMap::new();
        let mut queue = VecDeque::from([self.root.as_str()]);
        while let Some(id) = queue.pop_front() {
            let Some(package) = self.all.get(id) else {
                continue;
            };
            if package.name == name {
                let mut path = vec![package];
                let mut at = id;
                while let Some(parent) = from.get(at) {
                    at = parent;
                    path.extend(self.all.get(at));
                }
                path.reverse();
                paths.push(path);
            }
            for next in needs(package) {
                if next != &self.root && !from.contains_key(next.as_str()) {
                    from.insert(next, id);
                    queue.push_back(next);
                }
            }
        }
        paths
    }
}

/// Why a build failed.
#[derive(Debug)]
pub enum Failure {
    /// Cargo did not run, or the project is not a plugin.
    Other(String),
    /// These crates do not build; Cargo has printed why.
    Crates(Vec<String>),
}

/// How to build.
#[derive(Clone, Debug)]
pub struct Build<'a> {
    /// The folder of the plugin.
    pub project: &'a Path,
    /// The Rust target.
    pub target: &'a str,
    /// The oldest glibc the library runs with (built with cargo-zigbuild).
    pub glibc: Option<&'a str>,
    /// More arguments for Cargo.
    pub arguments: &'a [String],
}

/// The crate an error line of Cargo names as the one that does not build.
fn failed_crate(line: &str) -> Option<&str> {
    let named = line
        .strip_prefix("error: could not compile `")
        .or_else(|| line.strip_prefix("error: failed to run custom build command for `"))?;
    named.split(['`', ' ']).next()
}

/// `line` without colours.
fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            chars.by_ref().find(char::is_ascii_alphabetic);
        } else {
            out.push(c);
        }
    }
    out
}

impl Build<'_> {
    /// Builds the plugin's library and answers its file.
    pub fn run(&self, plugin: &str) -> Result<PathBuf, Failure> {
        let mut command = tool("CARGO", "cargo", self.project);
        let target = match self.glibc {
            Some(version) => format!("{}.{version}", self.target),
            None => self.target.to_owned(),
        };
        command
            .arg(if self.glibc.is_some() {
                "zigbuild"
            } else {
                "build"
            })
            .args(["--release", "--message-format=json-render-diagnostics"])
            .args(["--target", &target])
            .args(self.arguments)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if std::io::stderr().is_terminal() && std::env::var_os("CARGO_TERM_COLOR").is_none() {
            command.env("CARGO_TERM_COLOR", "always");
        }
        let mut child = command
            .spawn()
            .map_err(|e| Failure::Other(format!("cannot run cargo: {e}")))?;
        // Cargo's messages go on to the terminal while the crate that fails is noted.
        let errors = child.stderr.take().map(|stderr| {
            std::thread::spawn(move || {
                let mut failed: Vec<String> = Vec::new();
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    eprintln!("{line}");
                    if let Some(name) = failed_crate(&plain(&line)).map(str::to_owned)
                        && !failed.contains(&name)
                    {
                        failed.push(name);
                    }
                }
                failed
            })
        });
        let mut library = None;
        if let Some(stdout) = child.stdout.take() {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                library = artifact(&line, plugin).or(library);
            }
        }
        let status = child.wait();
        let failed = errors.and_then(|e| e.join().ok()).unwrap_or_default();
        if !status.is_ok_and(|s| s.success()) {
            return Err(if failed.is_empty() {
                Failure::Other("cargo build failed, see its message above".to_owned())
            } else {
                Failure::Crates(failed)
            });
        }
        library.ok_or_else(|| {
            Failure::Other(
                "the build made no plugin library: Cargo.toml needs\n\n[lib]\ncrate-type = [\"cdylib\"]"
                    .to_owned(),
            )
        })
    }
}

/// The plugin's library in a JSON message of Cargo.
fn artifact(line: &str, plugin: &str) -> Option<PathBuf> {
    let message: Value = serde_json::from_str(line).ok()?;
    if text(&message, "reason") != "compiler-artifact" || text(&message, "package_id") != plugin {
        return None;
    }
    let cdylib = list(message.get("target")?, "crate_types").any(|t| t == "cdylib");
    list(&message, "filenames")
        .filter_map(Value::as_str)
        .map(PathBuf::from)
        .find(|f| {
            cdylib
                && f.extension()
                    .is_some_and(|e| ["so", "dylib", "dll", "wasm"].iter().any(|x| e == *x))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_crate_that_fails_is_named() {
        let line = plain(
            "\u{1b}[1m\u{1b}[91merror\u{1b}[0m: could not compile `mio` (lib) due to 47 previous errors",
        );
        assert_eq!(failed_crate(&line), Some("mio"));
        assert_eq!(
            failed_crate("error: failed to run custom build command for `ring v0.17.14`"),
            Some("ring")
        );
        assert_eq!(
            failed_crate("error: no matching package named `x` found"),
            None
        );
    }

    #[test]
    fn the_way_to_a_crate_leaves_out_development_dependencies() {
        let node = |id: &str, deps: &[(&str, &str)]| {
            let deps: Vec<Value> = deps
                .iter()
                .map(|(to, kind)| serde_json::json!({"pkg": to, "dep_kinds": [{"kind": kind}]}))
                .collect();
            serde_json::json!({"id": id, "deps": deps})
        };
        let package =
            |id: &str| serde_json::json!({"id": id, "name": id, "manifest_path": "/x/Cargo.toml"});
        let all: Vec<Value> = ["shop", "http", "ring", "bench"].map(package).into();
        let metadata = serde_json::json!({
            "packages": all,
            "resolve": {"root": "shop", "nodes": [
                node("shop", &[("bench", "dev"), ("http", "normal")]),
                node("http", &[("ring", "build")]),
                node("ring", &[]),
                node("bench", &[("ring", "normal")]),
            ]},
        });
        let packages = Packages::parse(&metadata.to_string()).unwrap_or_else(|e| panic!("{e}"));
        let names = |name| {
            packages
                .path_to(name)
                .map(|p| p.iter().map(|p| p.name.clone()).collect::<Vec<_>>())
        };
        assert_eq!(
            names("ring"),
            Some(vec![
                "shop".to_owned(),
                "http".to_owned(),
                "ring".to_owned()
            ])
        );
        assert_eq!(names("bench"), None);
    }
}
