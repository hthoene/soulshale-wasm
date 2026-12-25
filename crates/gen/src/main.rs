//! `soulshale-wasm-gen [--check] [DIR]`: writes the WIT packages (`crates/guest/wit`) and the
//! generated code of the Go, C# and Java SDKs (`sdk/`) into the checkout of soulshale-wasm in `DIR`
//! (default: the current folder), or with `--check` fails when a file differs from what the ABI gives.
//! `soulshale-wasm-gen --emit host|guest|fake FILE` writes the host glue, the guest adapter or the tests' fake host (the
//! crates generate them in their build scripts; this is for reading them).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn run(root: &Path, check: bool) -> Result<(), String> {
    if !root.join("crates/guest").is_dir() {
        return Err(format!(
            "{} is no checkout of soulshale-wasm",
            root.display()
        ));
    }
    let dir = &root.join("crates/guest/wit");
    let model = soulshale_wasm_gen::model::Model::build()?;
    soulshale_wasm_gen::caps::check(&model)?;
    let files = soulshale_wasm_gen::wit::files(&model);
    let events: Vec<String> = model
        .event_records
        .iter()
        .map(|r| model.wit_record(r))
        .collect();
    let released = soulshale_wasm_gen::released::merged(&soulshale_wasm_gen::released::lines(
        &files, &events,
    ))?;
    let wit: Vec<(PathBuf, String)> = files
        .into_iter()
        .map(|(path, content)| (dir.join(path), content))
        .collect();
    sync(&wit, check, "the WIT")?;
    soulshale_wasm_gen::validate(dir)?;
    let list = root.join("crates/gen/src/released.txt");
    sync(&[(list, released)], check, "the list of released shapes")?;
    let w = soulshale_wasm_gen::sdk::Wit::load(dir)?;
    let sdk = vec![
        (
            root.join("sdk/go/wit/guest.wit"),
            soulshale_wasm_gen::wit::guest_with(&model, false),
        ),
        (
            root.join("sdk/go/bindings/exports/export_soulshale_guest_callbacks/callbacks.go"),
            soulshale_wasm_gen::go::callbacks(&w)?,
        ),
        (
            root.join("sdk/go/generated.go"),
            soulshale_wasm_gen::go::root(&model, &w)?,
        ),
        (
            root.join("sdk/dotnet/Generated.cs"),
            soulshale_wasm_gen::csharp::generate(&model, &w)?,
        ),
    ];
    sync(&sdk, check, "the SDKs' generated code")?;
    let java_dir = root.join("sdk/java/src/generated/java");
    let java: Vec<(PathBuf, String)> = soulshale_wasm_gen::java::generate(&model, &w)?
        .into_iter()
        .map(|(path, content)| (java_dir.join(path), content))
        .collect();
    sync(&java, check, "the Java SDK's generated code")?;
    prune(&java_dir, &java, check)
}

/// Removes files of the generated folder `dir` the generator no longer writes, or with
/// `check` fails when there is one.
fn prune(dir: &Path, files: &[(PathBuf, String)], check: bool) -> Result<(), String> {
    let mut extra = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if !files.iter().any(|(p, _)| *p == path) {
                extra.push(path);
            }
        }
    }
    if extra.is_empty() {
        return Ok(());
    }
    if check {
        let names: Vec<String> = extra.iter().map(|p| p.display().to_string()).collect();
        return Err(format!(
            "the Java SDK's generated code has files the generator does not write ({}); run `cargo run -p soulshale-wasm-gen`",
            names.join(", ")
        ));
    }
    for path in extra {
        std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// Writes the files that differ, or with `check` fails when one does.
fn sync(files: &[(PathBuf, String)], check: bool, what: &str) -> Result<(), String> {
    let mut stale = Vec::new();
    for (target, content) in files {
        let current = std::fs::read_to_string(target).unwrap_or_default();
        if current == *content {
            continue;
        }
        if check {
            stale.push(target.display().to_string());
        } else {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            std::fs::write(target, content).map_err(|e| format!("{}: {e}", target.display()))?;
        }
    }
    if stale.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{what} is out of date ({}); run `cargo run -p soulshale-wasm-gen`",
            stale.join(", ")
        ))
    }
}

fn emit(what: &str, file: &Path) -> Result<(), String> {
    let model = soulshale_wasm_gen::model::Model::build()?;
    let code = match what {
        "host" => soulshale_wasm_gen::host::generate(&model)?,
        "guest" => soulshale_wasm_gen::guest::generate(&model)?,
        "fake" => soulshale_wasm_gen::fake::generate(&model)?,
        _ => return Err(format!("--emit {what}: host, guest or fake")),
    };
    std::fs::write(file, code).map_err(|e| format!("{}: {e}", file.display()))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [flag, what, file] = args.as_slice()
        && flag == "--emit"
    {
        return match emit(what, Path::new(file)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let mut check = false;
    let mut root = PathBuf::from(".");
    for arg in std::env::args().skip(1) {
        if arg == "--check" {
            check = true;
        } else {
            root = PathBuf::from(arg);
        }
    }
    match run(&root, check) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
