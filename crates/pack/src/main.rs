//! `soulshale-wasm`: creates, builds, packs and inspects Soulshale plugins.
//!
//! - `soulshale-wasm new <folder>` creates a Rust project that builds as a native plugin and as a
//!   WebAssembly plugin ([`new`]), with `--template` from somebody else's starter project
//!   ([`template`]).
//! - `soulshale-wasm build [<folder>]` builds both of a project: `dist/<id>.soul` and
//!   `dist/<id>.wasm` ([`build`]).
//! - `soulshale-wasm versions` prints the versions of the SDK and the guest adapter that belong
//!   together ([`versions`]).
//! - `soulshale-wasm pack <component.wasm> [--manifest wasm-plugin.toml] [--lang <dir>]
//!   [-o <out.wasm>]` inserts the manifest (its `api` taken from the component's imports;
//!   without `permissions` it requests every safe capability) and the language files
//!   (`<locale>.json` of `--lang`, else of `lang/` beside the manifest), and shows the
//!   capabilities.
//! - `soulshale-wasm inspect <plugin.wasm>` shows a plugin's manifest and imports.
//! - `soulshale-wasm componentize-java <teavm.wasm> --wit <wit folder> -o <out.wasm>` makes a
//!   component of the module TeaVM built for a Java plugin ([`teavm`]).

mod build;
mod cargo;
mod new;
mod scan;
mod soul;
mod teavm;
mod template;
mod versions;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use soulshale_wasm_manifest::{self as manifest, Manifest};

const USAGE: &str = "\
Creates and builds Soulshale plugins.

Rust plugins, native and WebAssembly from one project:
  soulshale-wasm new <folder> [--id <id>] [--server <release>]
      creates a project; the folder's name is the plugin's id
      --template <from>      start from this folder or <git address>[#<branch or tag>] instead of
                             the example; fills in __plugin_id__, __plugin_name__,
                             __plugin_crate__ and __PluginType__, and the versions in lines of
                             Cargo.toml that end with # __plugin_sdk__ or # __plugin_guest__
  soulshale-wasm build [<folder>] [--native | --wasm] [-o <folder>] [-- <cargo arguments>]
      builds dist/<id>.soul (native) and dist/<id>.wasm (WebAssembly)
      --target <target>      the system of the native library (default: this one)
      --glibc <version>      Linux: the oldest glibc it runs with (needs cargo-zigbuild)
      --libraries <folder>   put the libraries <folder>/<target>/ into the .soul, build none
  soulshale-wasm versions [--server <release>]
      prints the SDK and guest adapter of a Soulshale release for Cargo.toml

WebAssembly components of any language:
  soulshale-wasm pack <component.wasm> [--manifest wasm-plugin.toml] [--lang <dir>] [-o <out.wasm>]
  soulshale-wasm inspect <plugin.wasm>
  soulshale-wasm componentize-java <teavm.wasm> --wit <wit folder> -o <out.wasm>

--server is the tag of a Soulshale release (default: the newest). new and versions also take
--layer <folder>, a checkout of soulshale-wasm, for a layer you build yourself.";

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// The `<locale>.json` files of a folder, sorted; none when there is no such folder.
fn lang_files(dir: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(Vec::new());
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(locale) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".json"))
        else {
            continue;
        };
        files.push((locale.to_ascii_lowercase(), read(&path)?));
    }
    files.sort();
    Ok(files)
}

/// Names the keys of the manifest `text` that mean nothing: a misspelled one would only show as a
/// plugin that behaves differently.
fn warn_unknown(file: &str, text: &str) {
    let unknown = Manifest::unknown_keys(text);
    if !unknown.is_empty() {
        eprintln!(
            "warning: {file}: unknown and left out: {} (known: {})",
            unknown.join(", "),
            soulshale_wasm_manifest::KEYS.join(", ")
        );
    }
}

fn pack(
    input: &Path,
    manifest_path: &Path,
    lang: Option<PathBuf>,
    output: Option<PathBuf>,
) -> Result<(), String> {
    let bytes = read(input)?;
    let text = std::fs::read_to_string(manifest_path)
        .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    let m = Manifest::parse(&text).map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    warn_unknown(&manifest_path.display().to_string(), &text);
    let lang = lang.unwrap_or_else(|| {
        manifest_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("lang")
    });
    let files = lang_files(&lang)?;
    let (packed, m) = seal(&bytes, m, &files)?;
    let output = output.unwrap_or_else(|| PathBuf::from(format!("{}.wasm", m.id)));
    std::fs::write(&output, &packed).map_err(|e| format!("{}: {e}", output.display()))?;
    println!("packed {} {} into {}", m.id, m.version, output.display());
    if !files.is_empty() {
        let locales: Vec<&str> = files.iter().map(|(l, _)| l.as_str()).collect();
        println!("  translations: {}", locales.join(" "));
    }
    print!("{}", show(&m));
    Ok(())
}

/// The component `bytes` with the manifest `m`, completed from its imports, and the language
/// files.
fn seal(
    bytes: &[u8],
    mut m: Manifest,
    files: &[(String, Vec<u8>)],
) -> Result<(Vec<u8>, Manifest), String> {
    if let Some(why) = m
        .permissions
        .iter()
        .chain(m.optional_permissions.keys())
        .find_map(|c| manifest::no_folder(c))
    {
        return Err(why);
    }
    let component = manifest::read(bytes)?;
    m.api = manifest::api(&component.imports);
    if m.permissions.is_empty() {
        m.permissions = manifest::safe_capabilities(&m.api);
        m.permissions
            .retain(|p| !m.optional_permissions.contains_key(p));
    }
    let unknown = |list: Vec<&String>, key: &str| {
        let unknown: Vec<&str> = list
            .into_iter()
            .map(String::as_str)
            .filter(|p| !manifest::known(p))
            .collect();
        if unknown.is_empty() {
            return Ok(());
        }
        Err(format!(
            "unknown capabilities in `{key}`: {}",
            unknown.join(", ")
        ))
    };
    unknown(m.permissions.iter().collect(), "permissions")?;
    unknown(
        m.optional_permissions.keys().collect(),
        "optional-permissions",
    )?;
    if let Some(both) = m
        .permissions
        .iter()
        .find(|p| m.optional_permissions.contains_key(*p))
    {
        return Err(format!(
            "`permissions` and `optional-permissions` both name {both}: the plugin does not load \
             without the first ones, so name it only where it belongs"
        ));
    }
    Ok((manifest::write_with(bytes, &m, Some(files))?, m))
}

/// The interfaces and capabilities of a manifest, as lines.
fn show(m: &Manifest) -> String {
    let safe: Vec<&str> = m
        .permissions
        .iter()
        .map(String::as_str)
        .filter(|p| !manifest::dangerous(p))
        .collect();
    format!(
        "  interfaces: {}\n  capabilities ({}): {}\n{}",
        m.api.len(),
        safe.len(),
        safe.join(" "),
        show_dangerous(m)
    )
}

/// The capabilities the owner of a server has to grant, as lines.
fn show_dangerous(m: &Manifest) -> String {
    let mut out = String::new();
    for d in m.permissions.iter().filter(|p| manifest::dangerous(p)) {
        if out.is_empty() {
            out += "  dangerous capabilities (the operator must grant them in plugins/wasm/permissions.toml):\n";
        }
        let what = manifest::warning(d).unwrap_or_else(|| manifest::functions_of(d).join(", "));
        out += &format!("    {d}: {what}\n");
    }
    if !m.optional_permissions.is_empty() {
        out += "  optional capabilities (the plugin loads without them):\n";
    }
    for (capability, reason) in &m.optional_permissions {
        out += &format!("    {capability}: {reason}\n");
        if let Some(what) = manifest::warning(capability) {
            out += &format!("      {what}\n");
        }
    }
    out
}

fn inspect(input: &Path) -> Result<(), String> {
    let component = manifest::read(&read(input)?)?;
    match &component.manifest {
        None => println!("no manifest (run `soulshale-wasm pack`)"),
        Some(Err(e)) => println!("invalid manifest: {e}"),
        Some(Ok(m)) => {
            println!("{} {} ({})", m.id, m.version, m.name);
            print!("{}", show(m));
        }
    }
    if !component.lang.is_empty() {
        let locales: Vec<&str> = component.lang.iter().map(|(l, _)| l.as_str()).collect();
        println!("  translations: {}", locales.join(" "));
    }
    println!("  imports ({}):", component.imports.len());
    for i in &component.imports {
        println!("    {i}");
    }
    Ok(())
}

/// The value of a flag.
fn value<'a>(it: &mut impl Iterator<Item = &'a String>, flag: &str) -> Result<&'a String, String> {
    it.next().ok_or_else(|| format!("{flag} needs a value"))
}

fn unknown(argument: &str) -> String {
    format!("unknown argument {argument}\n\n{USAGE}")
}

fn run_build(args: &[String]) -> Result<(), String> {
    let mut options = build::Options {
        project: PathBuf::from("."),
        ..build::Options::default()
    };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--native" => options.native = true,
            "--wasm" => options.wasm = true,
            "--target" => options.target = Some(value(&mut it, arg)?.clone()),
            "--glibc" => options.glibc = Some(value(&mut it, arg)?.clone()),
            "--libraries" => options.libraries = Some(value(&mut it, arg)?.into()),
            "-o" | "--output" => options.output = Some(value(&mut it, arg)?.into()),
            "--" => options.arguments = it.by_ref().cloned().collect(),
            flag if flag.starts_with('-') => return Err(unknown(flag)),
            folder => options.project = PathBuf::from(folder),
        }
    }
    build::build(&options)
}

fn run_new(args: &[String]) -> Result<(), String> {
    let (mut folder, mut id, mut template) = (None, None, None);
    let (mut server, mut layer) = (None, None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--id" => id = Some(value(&mut it, arg)?.as_str()),
            "--template" => template = Some(value(&mut it, arg)?.as_str()),
            "--server" => server = Some(value(&mut it, arg)?.as_str()),
            "--layer" => layer = Some(value(&mut it, arg)?.as_str()),
            flag if flag.starts_with('-') || folder.is_some() => return Err(unknown(flag)),
            name => folder = Some(name),
        }
    }
    let folder = folder.ok_or("soulshale-wasm new needs the folder of the new plugin")?;
    new::new(Path::new(folder), id, template, || pair(server, layer))
}

/// The SDK and the guest adapter of a checkout, or else of a server release.
fn pair(server: Option<&str>, layer: Option<&str>) -> Result<versions::Pair, String> {
    match layer {
        Some(dir) => versions::checkout(Path::new(dir)),
        None => versions::released(server),
    }
}

fn run_versions(args: &[String]) -> Result<(), String> {
    let pair = match args {
        [] => pair(None, None)?,
        [flag, tag] if flag == "--server" => pair(Some(tag), None)?,
        [flag, dir] if flag == "--layer" => pair(None, Some(dir))?,
        _ => return Err(unknown(&args.join(" "))),
    };
    println!(
        "# {}\n# Does a library of yours, such as SoulKit, bring these two already? Then leave the lines \
         out, or name\n# exactly the library's versions: a plugin works with one SDK only.\n{}",
        pair.from,
        pair.lines()
    );
    Ok(())
}

fn run(args: &[String]) -> Result<(), String> {
    match args {
        [cmd, rest @ ..] if cmd == "new" => run_new(rest),
        [cmd, rest @ ..] if cmd == "build" => run_build(rest),
        [cmd, rest @ ..] if cmd == "versions" => run_versions(rest),
        [cmd] if matches!(cmd.as_str(), "help" | "-h" | "--help") => {
            println!("{USAGE}");
            Ok(())
        }
        [cmd, input, rest @ ..] if cmd == "pack" => {
            let mut manifest_path = PathBuf::from("wasm-plugin.toml");
            let mut lang = None;
            let mut output = None;
            let mut it = rest.iter();
            while let Some(flag) = it.next() {
                let value = it.next().ok_or(USAGE)?;
                match flag.as_str() {
                    "--manifest" => manifest_path = PathBuf::from(value),
                    "--lang" => lang = Some(PathBuf::from(value)),
                    "-o" | "--output" => output = Some(PathBuf::from(value)),
                    _ => return Err(USAGE.to_owned()),
                }
            }
            pack(Path::new(input), &manifest_path, lang, output)
        }
        [cmd, input] if cmd == "inspect" => inspect(Path::new(input)),
        [cmd, input, rest @ ..] if cmd == "componentize-java" => {
            let mut wit = None;
            let mut output = None;
            let mut it = rest.iter();
            while let Some(flag) = it.next() {
                let value = it.next().ok_or(USAGE)?;
                match flag.as_str() {
                    "--wit" => wit = Some(PathBuf::from(value)),
                    "-o" | "--output" => output = Some(PathBuf::from(value)),
                    _ => return Err(USAGE.to_owned()),
                }
            }
            let (Some(wit), Some(output)) = (wit, output) else {
                return Err(USAGE.to_owned());
            };
            let component = teavm::componentize(&read(Path::new(input))?, &wit)?;
            std::fs::write(&output, component).map_err(|e| format!("{}: {e}", output.display()))?;
            println!("wrote {}", output.display());
            Ok(())
        }
        _ => Err(USAGE.to_owned()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
