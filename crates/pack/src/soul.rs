//! The package of a native plugin: a `.soul` file with `plugin.toml`, the library of each system
//! in `native/<target>/`, and the plugin's other files.

use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};

use zip::write::SimpleFileOptions;

/// The systems Soulshale has releases for: Rust target and name.
pub const SYSTEMS: [(&str, &str); 5] = [
    ("x86_64-unknown-linux-gnu", "Linux x86_64"),
    ("aarch64-unknown-linux-gnu", "Linux aarch64"),
    ("x86_64-pc-windows-msvc", "Windows x86_64"),
    ("aarch64-apple-darwin", "macOS aarch64"),
    ("x86_64-apple-darwin", "macOS x86_64"),
];

/// The name of a system, with its target when Soulshale has no release for it.
pub fn system(target: &str) -> String {
    SYSTEMS.iter().find(|(t, _)| *t == target).map_or_else(
        || format!("{target} (no Soulshale release)"),
        |(_, name)| (*name).to_owned(),
    )
}

/// The file name of the library `name` on `target`.
fn library_file(name: &str, target: &str) -> String {
    if target.contains("windows") {
        format!("{name}.dll")
    } else if target.contains("apple") {
        format!("lib{name}.dylib")
    } else {
        format!("lib{name}.so")
    }
}

/// The libraries in `<dir>/<target>/`, one per system.
pub fn libraries(dir: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut out = Vec::new();
    for entry in entries.flatten().filter(|e| e.path().is_dir()) {
        let target = entry.file_name().to_string_lossy().into_owned();
        let wanted = PathBuf::from(library_file("plugin", &target));
        let extension = wanted.extension().unwrap_or_default();
        let files: Vec<PathBuf> = std::fs::read_dir(entry.path())
            .map_err(|e| format!("{}: {e}", entry.path().display()))?
            .flatten()
            .map(|f| f.path())
            .filter(|f| f.extension() == Some(extension))
            .collect();
        let [file] = files.as_slice() else {
            return Err(format!(
                "{} must hold one .{} file, it holds {}",
                entry.path().display(),
                extension.to_string_lossy(),
                files.len()
            ));
        };
        out.push((target, file.clone()));
    }
    if out.is_empty() {
        return Err(format!("{} holds no <target>/<library>", dir.display()));
    }
    // In the order of the systems, others after them.
    out.sort_by_key(|(t, _)| {
        let known = SYSTEMS.iter().position(|(s, _)| s == t);
        (known.unwrap_or(SYSTEMS.len()), t.clone())
    });
    Ok(out)
}

/// The files of the project that belong into its package: translations, a data and resource
/// pack, and the licence.
fn files(project: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let mut out = Vec::new();
    for name in [
        "LICENSE",
        "LICENSE.md",
        "LICENSE.txt",
        "NOTICE",
        "pack.mcmeta",
    ] {
        let path = project.join(name);
        if path.is_file() {
            out.push((name.to_owned(), path));
        }
    }
    let mut folders = vec!["lang".to_owned()];
    if project.join("pack.mcmeta").is_file() {
        folders.extend(["data".to_owned(), "assets".to_owned()]);
    }
    while let Some(folder) = folders.pop() {
        let path = project.join(&folder);
        if !path.is_dir() {
            continue;
        }
        let entries = std::fs::read_dir(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        for entry in entries.flatten() {
            let name = format!("{folder}/{}", entry.file_name().to_string_lossy());
            if entry.path().is_dir() {
                folders.push(name);
            } else {
                out.push((name, entry.path()));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Writes the package `output` of the plugin in `project` with the library `name` for each
/// system.
pub fn write(
    project: &Path,
    name: &str,
    libraries: &[(String, PathBuf)],
    output: &Path,
) -> Result<(), String> {
    let mut contents = vec![("plugin.toml".to_owned(), project.join("plugin.toml"))];
    contents.extend(files(project)?);
    for (target, file) in libraries {
        let entry = format!("native/{target}/{}", library_file(name, target));
        contents.push((entry, file.clone()));
    }
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (entry, file) in contents {
        let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        zip.start_file(entry.as_str(), SimpleFileOptions::default())
            .map_err(|e| format!("{entry}: {e}"))?;
        zip.write_all(&bytes).map_err(|e| format!("{entry}: {e}"))?;
    }
    let bytes = zip.finish().map_err(|e| e.to_string())?.into_inner();
    std::fs::write(output, bytes).map_err(|e| format!("{}: {e}", output.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_package_holds_the_libraries_of_every_system() {
        let dir = std::env::temp_dir().join(format!("soulshale-wasm-soul-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let put = |file: &str| {
            let file = dir.join(file);
            let made = std::fs::create_dir_all(file.parent().unwrap_or(&dir))
                .and_then(|()| std::fs::write(&file, "x"));
            assert!(made.is_ok(), "{}: {made:?}", file.display());
        };
        put("plugin.toml");
        put("lang/en_us.json");
        put("Cargo.toml");
        for (target, _) in SYSTEMS {
            put(&format!(
                "native/{target}/{}",
                library_file("built", target)
            ));
        }
        let package = dir.join("shop.soul");
        let names = libraries(&dir.join("native"))
            .and_then(|l| write(&dir, "shop", &l, &package))
            .and_then(|()| std::fs::File::open(&package).map_err(|e| e.to_string()))
            .and_then(|f| zip::ZipArchive::new(f).map_err(|e| e.to_string()))
            .map(|z| {
                z.file_names()
                    .flatten()
                    .map(String::from)
                    .collect::<Vec<_>>()
            });
        let _ = std::fs::remove_dir_all(&dir);
        let mut names = names.unwrap_or_else(|e| panic!("{e}"));
        names.sort();
        assert_eq!(
            names,
            [
                "lang/en_us.json",
                "native/aarch64-apple-darwin/libshop.dylib",
                "native/aarch64-unknown-linux-gnu/libshop.so",
                "native/x86_64-apple-darwin/libshop.dylib",
                "native/x86_64-pc-windows-msvc/shop.dll",
                "native/x86_64-unknown-linux-gnu/libshop.so",
                "plugin.toml",
            ]
        );
    }
}
