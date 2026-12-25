//! `soulshale-wasm new`: a project that builds as a native plugin and as a WebAssembly plugin.
//!
//! The plugin is `examples/hello` with another id, so what a new project starts with is built
//! and loaded by the tests. A [`template`] takes its place on request.

use std::path::{Path, PathBuf};

use soulshale_wasm_manifest as manifest;

use crate::template;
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

/// A file of a new project.
pub struct File {
    /// In the project's folder.
    pub path: PathBuf,
    pub bytes: Vec<u8>,
    /// Whether it can be run, as a script.
    pub program: bool,
}

impl File {
    fn write(&self, folder: &Path) -> std::io::Result<()> {
        use std::io::Write;
        let path = folder.join(&self.path);
        path.parent().map_or(Ok(()), std::fs::create_dir_all)?;
        let mut file = std::fs::File::create_new(path)?;
        file.write_all(&self.bytes)?;
        #[cfg(unix)]
        if self.program {
            use std::os::unix::fs::PermissionsExt;
            let mode = file.metadata()?.permissions().mode();
            file.set_permissions(PermissionsExt::from_mode(mode | 0o111))?;
        }
        Ok(())
    }
}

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
pub fn words(id: &str) -> Vec<String> {
    id.split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| w[..1].to_ascii_uppercase() + &w[1..])
        .collect()
}

/// The example's code without the functions it offers to other plugins.
fn without_calls(code: &str) -> String {
    let cut = code.split_once("        // Functions for other plugins.");
    let end = cut.and_then(|(head, rest)| Some((head, rest.split_once(".register()?;\n\n")?.1)));
    end.map_or_else(|| code.to_owned(), |(head, tail)| format!("{head}{tail}"))
        .replace(" and functions for other\n//! plugins.", ".\n//!")
}

/// The files of the project with the id `id`: path and text. `calls`: the SDK can offer functions
/// to other plugins.
fn files(id: &str, pair: &Pair, calls: bool) -> Vec<(&'static str, String)> {
    let words = words(id);
    let (name, ty) = (words.join(" "), words.concat());
    let nodes = |text: &str| text.replace("\"hello.", &format!("\"{id}."));
    let code = if calls {
        CODE.to_owned()
    } else {
        without_calls(CODE)
    };
    let code = nodes(&code)
        .replace("offer(\"hello\"", &format!("offer(\"{id}\""))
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
    let readme = match README.split_once("## Functions for other plugins") {
        Some((head, rest)) if !calls => match rest.split_once("## How to go on") {
            Some((_, tail)) => format!("{head}## How to go on{tail}"),
            None => README.to_owned(),
        },
        _ => README.to_owned(),
    };
    let readme = readme.replace("{{id}}", id).replace("{{name}}", &name);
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

/// Creates the project in `folder`, which must be new or empty, from `template` or else from the
/// example.
pub fn new(
    folder: &Path,
    id: Option<&str>,
    template: Option<&str>,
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
    let (files, from) = match template {
        Some(template) => {
            let mut files = template::read(template)?;
            let filled = template::fill(&mut files, &id, pair)?;
            if !filled.id {
                eprintln!(
                    "warning: the template has no `__plugin_id__`: put the plugin's id into the \
                     files yourself"
                );
            }
            for placeholder in &filled.unknown {
                eprintln!("warning: unknown placeholder, left as it is: {placeholder}");
            }
            let from = filled.from.unwrap_or_else(|| {
                "the versions of the SDK and the guest adapter the template names".to_owned()
            });
            (files, from)
        }
        None => {
            let pair = pair()?;
            let calls = pair.has_calls()?;
            let files = files(&id, &pair, calls)
                .into_iter()
                .map(|(path, text)| File {
                    path: path.into(),
                    bytes: text.into_bytes(),
                    program: false,
                });
            (files.collect(), pair.from)
        }
    };
    for file in &files {
        file.write(folder)
            .map_err(|e| format!("{}: {e}", folder.join(&file.path).display()))?;
    }
    println!(
        "Created the plugin {id} in {} for {from}.\n\nNext:\n  cd {}\n  soulshale-wasm build",
        folder.display(),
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
            old_layer: None,
        };
        for (name, text) in files("my-shop", &pair, true) {
            let left = [
                "\"hello.",
                "\"Hello\"",
                "Hello {",
                "(Hello)",
                "{{",
                "id = \"hello\"",
                "offer(\"hello",
            ]
            .into_iter()
            // GitHub's own expressions.
            .find(|l| text.replace("${{", "").contains(l));
            assert_eq!(left, None, "{name}:\n{text}");
        }
        let code = without_calls(CODE);
        assert!(CODE.contains("offer(") && !code.contains("offer(") && !code.contains("data!"));
        assert!(code.contains("Ok(Hello { greeting })"), "{code}");
        let texts = |calls| -> usize {
            let files = files("my-shop", &pair, calls);
            files
                .iter()
                .filter(|(_, t)| t.contains("set_greeting") || t.contains("other plugins"))
                .count()
        };
        assert_eq!((texts(true), texts(false)), (2, 0));
        assert_eq!(words("my-shop_2"), ["My", "Shop", "2"]);
        assert!(check_id("my-shop").is_ok());
        assert!(check_id("test").is_err() && check_id("3d").is_err());
    }
}
