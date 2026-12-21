//! `soulshale-wasm`: packs and inspects Soulshale WebAssembly plugins.
//!
//! - `soulshale-wasm pack <component.wasm> [--manifest wasm-plugin.toml] [--lang <dir>]
//!   [-o <out.wasm>]` inserts the manifest (its `api` taken from the component's imports;
//!   without `permissions` it requests every safe capability) and the language files
//!   (`<locale>.json` of `--lang`, else of `lang/` beside the manifest), and shows the
//!   capabilities.
//! - `soulshale-wasm inspect <plugin.wasm>` shows a plugin's manifest and imports.
//! - `soulshale-wasm componentize-java <teavm.wasm> --wit <wit folder> -o <out.wasm>` makes a
//!   component of the module TeaVM built for a Java plugin ([`teavm`]).

mod teavm;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use soulshale_wasm_manifest::{self as manifest, Manifest};

const USAGE: &str = "usage:\n  soulshale-wasm pack <component.wasm> [--manifest wasm-plugin.toml] [--lang <dir>] [-o <out.wasm>]\n  soulshale-wasm inspect <plugin.wasm>\n  soulshale-wasm componentize-java <teavm.wasm> --wit <wit folder> -o <out.wasm>";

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

fn pack(
    input: &Path,
    manifest_path: &Path,
    lang: Option<PathBuf>,
    output: Option<PathBuf>,
) -> Result<(), String> {
    let bytes = read(input)?;
    let text = std::fs::read_to_string(manifest_path)
        .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    let mut m = Manifest::parse(&text).map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    let component = manifest::read(&bytes)?;
    m.api = manifest::api(&component.imports);
    if m.permissions.is_empty() {
        m.permissions = manifest::safe_capabilities(&m.api);
    }
    let unknown: Vec<&String> = m
        .permissions
        .iter()
        .filter(|p| !manifest::known(p))
        .collect();
    if !unknown.is_empty() {
        return Err(format!(
            "unknown capabilities in `permissions`: {}",
            unknown
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let lang = lang.unwrap_or_else(|| {
        manifest_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("lang")
    });
    let files = lang_files(&lang)?;
    let packed = manifest::write_with(&bytes, &m, Some(&files))?;
    let output = output.unwrap_or_else(|| PathBuf::from(format!("{}.wasm", m.id)));
    std::fs::write(&output, &packed).map_err(|e| format!("{}: {e}", output.display()))?;
    println!("packed {} {} into {}", m.id, m.version, output.display());
    if !files.is_empty() {
        let locales: Vec<&str> = files.iter().map(|(l, _)| l.as_str()).collect();
        println!("  translations: {}", locales.join(" "));
    }
    show(&m);
    Ok(())
}

fn show(m: &Manifest) {
    println!("  interfaces: {}", m.api.len());
    let (dangerous, safe): (Vec<&String>, Vec<&String>) =
        m.permissions.iter().partition(|p| manifest::dangerous(p));
    println!(
        "  capabilities ({}): {}",
        safe.len(),
        safe.iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    );
    if !dangerous.is_empty() {
        println!(
            "  dangerous capabilities (the operator must grant them in plugins/wasm/permissions.toml):"
        );
        for d in dangerous {
            println!("    {d}: {}", manifest::functions_of(d).join(", "));
        }
    }
}

fn inspect(input: &Path) -> Result<(), String> {
    let component = manifest::read(&read(input)?)?;
    match &component.manifest {
        None => println!("no manifest (run `soulshale-wasm pack`)"),
        Some(Err(e)) => println!("invalid manifest: {e}"),
        Some(Ok(m)) => {
            println!("{} {} ({})", m.id, m.version, m.name);
            show(m);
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

fn run(args: &[String]) -> Result<(), String> {
    match args {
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
