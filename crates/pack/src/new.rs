//! `soulshale-wasm new`: a project that builds as a native plugin and as a WebAssembly plugin.
//!
//! The plugin is `examples/hello` with another id, so what a new project starts with is built
//! and loaded by the tests.

use std::path::Path;

use soulshale_wasm_manifest as manifest;

use crate::versions::Pair;

const CODE: &str = include_str!("../../../examples/hello/src/lib.rs");
const PLUGIN: &str = include_str!("../../../examples/hello/plugin.toml");
const CONFIG: &str = include_str!("../../../examples/hello/config.toml");
const LANG: &str = include_str!("../../../examples/hello/lang/en_us.json");
const README: &str = include_str!("../template/README.md");
const WORKFLOW: &str = include_str!("../template/build.yml");
const TOOLCHAIN: &str = include_str!("../template/rust-toolchain.toml");
const IGNORE: &str = include_str!("../template/gitignore");

/// Names Cargo or Rust keep for themselves.
const KEPT: [&str; 14] = [
    "alloc",
    "async",
    "await",
    "build",
    "const",
    "core",
    "crate",
    "deps",
    "examples",
    "proc_macro",
    "std",
    "test",
    "type",
    "wasm",
];

/// Whether the plugin's crate may have the id as its name.
fn check_id(id: &str) -> Result<(), String> {
    manifest::check_id(id)?;
    if !id.starts_with(|c: char| c.is_ascii_lowercase())
        || KEPT.contains(&id.replace('-', "_").as_str())
        || id.starts_with("soulshale-plugin")
        || id.starts_with("soulshale-wasm")
    {
        return Err(format!(
            "`id` \"{id}\" cannot be the name of a Rust crate: start with a letter, and take no \
             name of Rust, Cargo or the SDK"
        ));
    }
    Ok(())
}

/// The words of an id: `my-plugin` is `My`, `Plugin`.
fn words(id: &str) -> Vec<String> {
    id.split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| w[..1].to_ascii_uppercase() + &w[1..])
        .collect()
}

/// The files of the project with the id `id`: path and text.
fn files(id: &str, pair: &Pair) -> Vec<(&'static str, String)> {
    let words = words(id);
    let (name, ty) = (words.join(" "), words.concat());
    let nodes = |text: &str| text.replace("\"hello.", &format!("\"{id}."));
    let code = nodes(CODE)
        .replace("struct Hello ", &format!("struct {ty} "))
        .replace("for Hello ", &format!("for {ty} "))
        .replace("Ok(Hello ", &format!("Ok({ty} "))
        .replace("(Hello)", &format!("({ty})"));
    let plugin = PLUGIN
        .replace("id = \"hello\"", &format!("id = \"{id}\""))
        .replace("name = \"Hello\"", &format!("name = \"{name}\""))
        .replace("version = \"1.0.0\"", "version = \"0.1.0\"")
        .replace("authors = [\"Soulshale\"]", "authors = []");
    let cargo = format!(
        "[package]\nname = \"{id}\"\n# The plugin's version is in plugin.toml.\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[lib]\ncrate-type = [\"cdylib\"]\n\n# These two belong together. For a newer Soulshale release: `soulshale-wasm versions`.\n{}\n[workspace]\n",
        pair.lines()
    );
    let readme = README.replace("{{id}}", id).replace("{{name}}", &name);
    vec![
        ("Cargo.toml", cargo),
        ("plugin.toml", plugin),
        ("config.toml", CONFIG.to_owned()),
        ("lang/en_us.json", nodes(LANG)),
        ("src/lib.rs", code),
        ("README.md", readme),
        ("rust-toolchain.toml", TOOLCHAIN.to_owned()),
        (".gitignore", IGNORE.to_owned()),
        (".github/workflows/build.yml", WORKFLOW.to_owned()),
    ]
}

/// Creates the project in `folder`, which must be new or empty.
pub fn new(
    folder: &Path,
    id: Option<&str>,
    pair: impl FnOnce() -> Result<Pair, String>,
) -> Result<(), String> {
    let id = match id {
        Some(id) => id.to_owned(),
        None => std::path::absolute(folder)
            .ok()
            .and_then(|f| Some(f.file_name()?.to_string_lossy().to_lowercase()))
            .unwrap_or_default()
            .replace([' ', '.'], "-"),
    };
    check_id(&id).map_err(|e| format!("{e}; name it with --id"))?;
    if std::fs::read_dir(folder).is_ok_and(|mut f| f.next().is_some()) {
        return Err(format!("{} is not empty", folder.display()));
    }
    let pair = pair()?;
    for (name, text) in files(&id, &pair) {
        let file = folder.join(name);
        file.parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&file, text))
            .map_err(|e| format!("{}: {e}", file.display()))?;
    }
    println!(
        "Created the plugin {id} in {} for {}.\n\nNext:\n  cd {}\n  soulshale-wasm build",
        folder.display(),
        pair.from,
        folder.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_of_the_example_is_left_in_a_new_project() {
        let pair = Pair {
            from: String::new(),
            sdk: "\"1\"".to_owned(),
            guest: "\"1\"".to_owned(),
        };
        for (name, text) in files("my-shop", &pair) {
            let left = [
                "\"hello.",
                "\"Hello\"",
                "Hello {",
                "(Hello)",
                "{{",
                "id = \"hello\"",
            ]
            .into_iter()
            // GitHub's own expressions.
            .find(|l| text.replace("${{", "").contains(l));
            assert_eq!(left, None, "{name}:\n{text}");
        }
        assert_eq!(words("my-shop_2"), ["My", "Shop", "2"]);
        assert!(check_id("my-shop").is_ok());
        assert!(check_id("test").is_err() && check_id("3d").is_err());
    }
}
