//! `soulshale-wasm`: packs and inspects Soulshale WebAssembly plugins.
//!
//! - `soulshale-wasm pack <component.wasm> [--manifest wasm-plugin.toml] [-o <out.wasm>]`
//!   inserts the manifest (its `api` taken from the component's imports; without
//!   `permissions` it requests every safe capability) and shows the capabilities.
//! - `soulshale-wasm inspect <plugin.wasm>` shows a plugin's manifest and imports.
//! - `soulshale-wasm componentize-java <teavm.wasm> --wit <wit folder> -o <out.wasm>` makes a
//!   component of the module TeaVM built for a Java plugin ([`teavm`]).

mod teavm;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use soulshale_wasm_manifest::{self as manifest, Manifest};

const USAGE: &str = "usage:\n  soulshale-wasm pack <component.wasm> [--manifest wasm-plugin.toml] [-o <out.wasm>]\n  soulshale-wasm inspect <plugin.wasm>\n  soulshale-wasm componentize-java <teavm.wasm> --wit <wit folder> -o <out.wasm>";

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn pack(input: &Path, manifest_path: &Path, output: Option<PathBuf>) -> Result<(), String> {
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
    let packed = manifest::write(&bytes, &m)?;
    let output = output.unwrap_or_else(|| PathBuf::from(format!("{}.wasm", m.id)));
    std::fs::write(&output, &packed).map_err(|e| format!("{}: {e}", output.display()))?;
    println!("packed {} {} into {}", m.id, m.version, output.display());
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
            let mut output = None;
            let mut it = rest.iter();
            while let Some(flag) = it.next() {
                let value = it.next().ok_or(USAGE)?;
                match flag.as_str() {
                    "--manifest" => manifest_path = PathBuf::from(value),
                    "-o" | "--output" => output = Some(PathBuf::from(value)),
                    _ => return Err(USAGE.to_owned()),
                }
            }
            pack(Path::new(input), &manifest_path, output)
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
