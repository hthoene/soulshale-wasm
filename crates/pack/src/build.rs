//! `soulshale-wasm build`: one project as a native plugin and as a WebAssembly plugin.

use std::path::{Path, PathBuf};

use soulshale_wasm_manifest::{self as manifest, Manifest};

use crate::cargo::{Build, Failure, Packages, WASM, has_target, host};
use crate::{lang_files, scan, seal, show_dangerous, soul, versions};

/// The description of the plugin.
const PLUGIN: &str = "plugin.toml";
/// What only the WebAssembly plugin needs, and what is different there.
const WASM_PLUGIN: &str = "wasm-plugin.toml";
/// What a plugin tells about itself: `plugin.toml` counts for both kinds.
const SHARED: [&str; 7] = [
    "id",
    "name",
    "version",
    "authors",
    "description",
    "website",
    "separate-values",
];

/// What to build.
#[derive(Debug, Default)]
pub struct Options {
    /// The folder of the plugin.
    pub project: PathBuf,
    /// Only the native plugin.
    pub native: bool,
    /// Only the WebAssembly plugin.
    pub wasm: bool,
    /// The system of the native library; this one without.
    pub target: Option<String>,
    /// The oldest glibc the native library runs with.
    pub glibc: Option<String>,
    /// A folder with a native library per target, built before.
    pub libraries: Option<PathBuf>,
    /// The folder of the results; `dist` in the project without.
    pub output: Option<PathBuf>,
    /// More arguments for Cargo.
    pub arguments: Vec<String>,
}

fn table(file: &Path) -> Result<Option<toml::Table>, String> {
    if !file.is_file() {
        return Ok(None);
    }
    std::fs::read_to_string(file)
        .map_err(|e| e.to_string())
        .and_then(|text| soulshale_wasm_manifest::table(&text))
        .map(Some)
        .map_err(|e| format!("{}: {e}", file.display()))
}

/// The manifest of the WebAssembly plugin: what `plugin.toml` tells about the plugin, and
/// everything of `wasm-plugin.toml`, which wins.
fn wasm_manifest(
    plugin: Option<&toml::Table>,
    wasm: Option<&toml::Table>,
) -> Result<(Manifest, Vec<String>), String> {
    let mut merged = toml::Table::new();
    let mut differs = Vec::new();
    for key in SHARED {
        if let Some(value) = plugin.and_then(|p| p.get(key)) {
            merged.insert(key.to_owned(), value.clone());
        }
    }
    for (key, value) in wasm.into_iter().flatten() {
        let before = merged.insert(key.clone(), value.clone());
        if before.is_some_and(|b| b != *value) {
            differs.push(key.clone());
        }
    }
    let manifest = Manifest::parse(&merged.to_string())?;
    Ok((manifest, differs))
}

/// What of the project a WebAssembly plugin does not have, one line each.
fn missing(project: &Path, plugin: Option<&toml::Table>, packages: &Packages) -> Vec<String> {
    let mut out = Vec::new();
    let relative = |file: &Path| {
        let file = file.strip_prefix(project).unwrap_or(file);
        file.display().to_string()
    };
    if let Some(root) = packages.plugin().and_then(|p| p.library.as_deref()) {
        for f in scan::scan(root) {
            out.push(format!(
                "{}:{}: `{}`: {}",
                relative(&f.file),
                f.line,
                f.name,
                f.what
            ));
        }
    }
    let listed = |key: &str| {
        plugin
            .and_then(|p| p.get(key)?.as_array())
            .is_some_and(|a| !a.is_empty())
    };
    if listed("depends") {
        out.push(format!(
            "{PLUGIN}: `depends`: the server does not check that these plugins are there"
        ));
    }
    if project.join("pack.mcmeta").is_file() {
        out.push("pack.mcmeta: a data pack inside the plugin".to_owned());
    }
    out
}

/// Builds the plugin and says what came out.
pub fn build(options: &Options) -> Result<(), String> {
    let project = std::path::absolute(&options.project)
        .map_err(|e| format!("{}: {e}", options.project.display()))?;
    if !project.join("Cargo.toml").is_file() {
        return Err(format!(
            "{} has no Cargo.toml: run this in the folder of a Rust plugin, or name it",
            project.display()
        ));
    }
    let both = options.native == options.wasm;
    let (native, wasm) = (both || options.native, both || options.wasm);
    let plugin = table(&project.join(PLUGIN))?;
    let packages = Packages::read(&project)?;
    let output = options
        .output
        .clone()
        .unwrap_or_else(|| project.join("dist"));
    std::fs::create_dir_all(&output).map_err(|e| format!("{}: {e}", output.display()))?;

    let mut done = Vec::new();
    if native {
        let plugin = plugin.as_ref().ok_or_else(|| {
            format!("{PLUGIN} is missing: it describes the native plugin (`--wasm` builds only the WebAssembly plugin)")
        })?;
        done.push(build_native(options, &project, plugin, &packages, &output)?);
    }
    let failed = if wasm {
        match build_wasm(options, &project, plugin.as_ref(), &packages, &output) {
            Ok(line) => {
                done.push(line);
                None
            }
            Err(e) => Some(e),
        }
    } else {
        None
    };
    if !done.is_empty() {
        println!("\n{}", done.join("\n"));
    }
    if let Some(e) = failed {
        return Err(format!("no WebAssembly plugin: {e}"));
    }
    if native && wasm {
        println!("Install one of the two on a server, not both.");
    }
    Ok(())
}

/// Builds the `.soul` package; answers what to tell about it.
fn build_native(
    options: &Options,
    project: &Path,
    plugin: &toml::Table,
    packages: &Packages,
    output: &Path,
) -> Result<String, String> {
    let text = |key: &str| plugin.get(key).and_then(toml::Value::as_str);
    let id = text("id").ok_or_else(|| format!("{PLUGIN}: `id` is missing"))?;
    if !manifest::valid_id(id) {
        return Err(format!(
            "{PLUGIN}: `id` \"{id}\" must be 1 to 64 of a-z, 0-9, _ and -"
        ));
    }
    if text("api").is_none() {
        return Err(format!("{PLUGIN}: `api` is missing (api = \"1.0\")"));
    }
    let library = text("library").map_or_else(|| id.replace('-', "_"), str::to_owned);
    let libraries = if let Some(dir) = &options.libraries {
        soul::libraries(dir)?
    } else {
        let target = match &options.target {
            Some(target) => target.clone(),
            None => host(project)?,
        };
        if !has_target(project, &target)? {
            return Err(no_target(&target));
        }
        let build = Build {
            project,
            target: &target,
            glibc: options.glibc.as_deref(),
            arguments: &options.arguments,
        };
        let file = build.run(&packages.root).map_err(|e| match e {
            Failure::Other(e) => e,
            Failure::Crates(names) => {
                format!("no native plugin: {} does not build", names.join(", "))
            }
        })?;
        vec![(target, file)]
    };
    let file = output.join(format!("{id}.soul"));
    soul::write(project, &library, &libraries, &file)?;
    let has = |target: &str| libraries.iter().any(|(t, _)| t == target);
    let runs: Vec<String> = libraries.iter().map(|(t, _)| soul::system(t)).collect();
    let lacks: Vec<&str> = soul::SYSTEMS
        .iter()
        .filter(|(t, _)| !has(t))
        .map(|(_, name)| *name)
        .collect();
    let mut out = format!(
        "Native plugin: {}\n  runs on: {}\n",
        file.display(),
        runs.join(", ")
    );
    if !lacks.is_empty() {
        out += &format!("  does not run on: {}\n", lacks.join(", "));
    }
    Ok(out + "  install: copy it into plugins/\n")
}

fn no_target(target: &str) -> String {
    format!("Rust cannot build for {target} yet: run `rustup target add {target}`")
}

/// Builds the `.wasm` plugin; answers what to tell about it.
fn build_wasm(
    options: &Options,
    project: &Path,
    plugin: Option<&toml::Table>,
    packages: &Packages,
    output: &Path,
) -> Result<String, String> {
    let wasm = table(&project.join(WASM_PLUGIN))?;
    if plugin.is_none() && wasm.is_none() {
        return Err(format!("{PLUGIN} is missing: it describes the plugin"));
    }
    let (manifest, differs) = wasm_manifest(plugin, wasm.as_ref())
        .map_err(|e| format!("{PLUGIN} and {WASM_PLUGIN}: {e}"))?;
    if let Some(wasm) = &wasm {
        crate::warn_unknown(WASM_PLUGIN, &wasm.to_string());
    }
    let missing = missing(project, plugin, packages);
    let list = |title: &str| {
        if missing.is_empty() {
            String::new()
        } else {
            format!("{title}\n    {}\n", missing.join("\n    "))
        }
    };
    versions::check(packages)?;
    if !has_target(project, WASM)? {
        return Err(no_target(WASM));
    }
    let build = Build {
        project,
        target: WASM,
        glibc: None,
        arguments: &options.arguments,
    };
    let component = build.run(&packages.root).map_err(|e| match e {
        Failure::Other(e) => e,
        Failure::Crates(names) => {
            why(&names, packages)
                + &list("\n  The plugin also uses what WebAssembly plugins do not have:")
        }
    })?;
    let bytes = std::fs::read(&component).map_err(|e| format!("{}: {e}", component.display()))?;
    let read = manifest::read(&bytes)?;
    if !read.imports.iter().any(|i| i.starts_with("soulshale:")) {
        let file = match packages.linked("soulshale-wasm-guest").first() {
            Some(path) if path.len() > 2 => format!(
                "src/lib.rs of the crate {}, which brings the adapter",
                path[path.len() - 2].name
            ),
            _ => "src/lib.rs".to_owned(),
        };
        return Err(format!(
            "the guest adapter is not in it: add this to {file}:\n\n#[cfg(target_arch = \"wasm32\")]\nuse soulshale_wasm_guest as _;"
        ));
    }
    let (packed, manifest) = seal(&bytes, manifest, &lang_files(&project.join("lang"))?)?;
    let file = output.join(format!("{}.wasm", manifest.id));
    std::fs::write(&file, packed).map_err(|e| format!("{}: {e}", file.display()))?;
    let mut out = format!(
        "WebAssembly plugin: {}\n  runs on: every system\n  install: copy it into plugins/wasm/\n",
        file.display()
    );
    if !differs.is_empty() {
        out += &format!(
            "  {WASM_PLUGIN} sets another {} than {PLUGIN}\n",
            differs.join(", ")
        );
    }
    out += &show_dangerous(&manifest);
    out += &list("  WebAssembly plugins do not have these; what uses them fails when it runs:");
    Ok(out)
}

/// Why the crates `names` keep the plugin from building for WebAssembly, and what to do.
fn why(names: &[String], packages: &Packages) -> String {
    let own = packages.plugin().map_or("", |p| p.name.as_str());
    let mut out = Vec::new();
    for name in names {
        if name.replace('-', "_") == own.replace('-', "_") {
            out.push(
                "the plugin's own code does not build for WebAssembly, see the errors above. Put \
                 #[cfg(not(target_arch = \"wasm32\"))] before code that only the native plugin needs."
                    .to_owned(),
            );
            continue;
        }
        let path = packages.path_to(name).unwrap_or_default();
        let version = path.last().map_or("", |p| p.version.as_str());
        let mut line = format!("the crate {name} {version} does not build for WebAssembly.");
        let way: Vec<&str> = path.iter().map(|p| p.name.as_str()).collect();
        if way.len() > 2 {
            line += &format!(" The plugin needs it through {}.", way[1..].join(" -> "));
        }
        let direct = way.get(1).copied().unwrap_or(name);
        line += &format!(
            " Use another crate, or only in the native plugin: move {direct} to \
             [target.'cfg(not(target_arch = \"wasm32\"))'.dependencies] in Cargo.toml and put \
             #[cfg(not(target_arch = \"wasm32\"))] before the code that uses it."
        );
        out.push(line);
    }
    out.join("\n  ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest_of(plugin: &str, wasm: Option<&str>) -> Result<(Manifest, Vec<String>), String> {
        let parse =
            |text: &str| -> toml::Table { text.parse().unwrap_or_else(|e| panic!("{text}: {e}")) };
        wasm_manifest(Some(&parse(plugin)), wasm.map(parse).as_ref())
    }

    #[test]
    fn keys_that_mean_nothing_are_named() {
        let text = "id = \"shop\"\nmemory = 64\nauthor = \"A\"\ncancel_on_crash = []\n[api]\n";
        assert_eq!(Manifest::unknown_keys(text), ["author", "cancel_on_crash"]);
        let all = Manifest {
            id: "shop".to_owned(),
            memory_mib: Some(64),
            deadline_ms: Some(20),
            threading: soulshale_wasm_manifest::Threading::PerOwner,
            cancel_on_crash: vec!["PLAYER_CHAT".to_owned()],
            late_events: vec!["PLAYER_JOIN".to_owned()],
            separate_values: true,
            optional_permissions: [("commands.watch".to_owned(), "It \"looks\".".to_owned())]
                .into(),
            ..Manifest::default()
        };
        assert!(Manifest::unknown_keys(&all.to_toml()).is_empty());
        let read = Manifest::parse(&all.to_toml()).unwrap_or_else(|e| panic!("{e}"));
        assert!(read.separate_values);
        assert_eq!(read.optional_permissions, all.optional_permissions);
        assert_eq!(read.late_events, all.late_events);
        let wrong = Manifest::parse("id = \"shop\"\nseparate-values = \"yes\"\n");
        assert!(wrong.is_err_and(|e| e.contains("`separate-values`")));
    }

    #[test]
    fn an_optional_capability_needs_a_reason() {
        let wasm = |text: &str| manifest_of("id = \"shop\"\n", Some(text)).map(|(m, _)| m);
        for text in [
            "optional-permissions = [\"commands.watch\"]",
            "[optional-permissions]\n\"commands.watch\" = true",
            "[optional-permissions]\n\"commands.watch\" = \" \"",
            // Without quotes the dot makes a table of it.
            "[optional-permissions]\ncommands.watch = \"It looks.\"",
        ] {
            let error = wasm(text).err().unwrap_or_default();
            assert!(error.contains("each with the reason"), "{text}: {error}");
        }
    }

    #[test]
    fn plugin_toml_describes_both_kinds() {
        let plugin = "id = \"shop\"\nname = \"Shop\"\nversion = \"1.2.0\"\nauthors = [\"A\"]\n\
                      api = \"1.0\"\nthreading = \"concurrent\"\nlibrary = \"shop\"\n\
                      separate-values = true\n";
        let (m, differs) = manifest_of(plugin, None).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((m.id.as_str(), m.name.as_str()), ("shop", "Shop"));
        assert_eq!((m.version.as_str(), m.authors.len()), ("1.2.0", 1));
        assert!(m.api.is_empty() && differs.is_empty() && m.separate_values);

        let wasm = "id = \"shop-wasm\"\nversion = \"1.2.0\"\nmemory = 128\n";
        let (m, differs) = manifest_of(plugin, Some(wasm)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((m.id.as_str(), m.name.as_str()), ("shop-wasm", "Shop"));
        assert_eq!(m.memory_mib, Some(128));
        assert_eq!(differs, ["id"]);
    }
}
