//! What a plugin's own source uses that WebAssembly plugins do not have.
//!
//! The plugin's modules are read as Rust tokens, so comments and strings do not count, and items
//! a `#[cfg(...)]` leaves out of the WebAssembly build are skipped. Names are matched without
//! types: it finds calls written the usual way, not ones behind another name or in a dependency.

use std::path::{Path, PathBuf};

use proc_macro2::{Delimiter, TokenStream, TokenTree};

/// Something that is missing in WebAssembly.
#[derive(Debug, PartialEq, Eq)]
struct Missing {
    /// What it is, in plain words.
    what: &'static str,
    /// The names that mean it: `name`, or `module::name`.
    names: &'static [&'static str],
}

const MISSING: &[Missing] = &[
    Missing {
        what: "services between plugins (the standard ones of soulshale_plugin::services work)",
        names: &["provide_service", "withdraw_service", "find_service"],
    },
    Missing {
        what: "world generation providers",
        names: &[
            "ChunkGenerator",
            "slots::generator",
            "generator_ids",
            "slots::populator",
            "Generator::named",
        ],
    },
    Missing {
        what: "the permission provider",
        names: &[
            "permission_provider",
            "slots::permissions",
            "permissions_with_location",
        ],
    },
    Missing {
        what: "structure transformers",
        names: &[
            "StructureGenerate",
            "STRUCTURE_GENERATE",
            "worldgen::transform",
        ],
    },
    Missing {
        what: "holding back a data pack (register the plugin's own with data_pack_dir)",
        names: &["defer_data_pack"],
    },
    Missing {
        what: "a check of data packs that waits (begin_check_packs tells its end later)",
        names: &["check_packs"],
    },
    Missing {
        what: "hosting other plugins",
        names: &["raw::hosting", "abi::hosting"],
    },
    Missing {
        what: "held command answers",
        names: &["commands::answer", "hold_answer", "release_answer"],
    },
    Missing {
        what: "running commands for programs",
        names: &[
            "NewProgram",
            "open_sender",
            "close_sender",
            "sender_has_permission",
        ],
    },
    Missing {
        what: "turning plugins on and off and loading them",
        names: &[
            "plugins::set_enabled",
            "plugins::load",
            "set_plugin_enabled",
            "load_plugin",
        ],
    },
    Missing {
        what: "threads of its own (use soulshale_plugin::scheduler)",
        names: &[
            "thread::spawn",
            "thread::scope",
            "thread::Builder",
            "thread_ctx",
            "calls::no_wait",
            "interop::no_wait",
        ],
    },
    Missing {
        what: "the network",
        names: &["net::TcpStream", "net::TcpListener", "net::UdpSocket"],
    },
    Missing {
        what: "other programs",
        names: &["process::Command"],
    },
];

/// A use of something missing.
#[derive(Debug, PartialEq, Eq)]
pub struct Found {
    /// What is missing.
    pub what: &'static str,
    /// The name in the source.
    pub name: String,
    /// The file.
    pub file: PathBuf,
    /// The line.
    pub line: usize,
}

/// Reads the crate with the root file `root`.
pub fn scan(root: &Path) -> Vec<Found> {
    let mut found = Vec::new();
    let folder = root.parent().unwrap_or(Path::new(""));
    let mut files = vec![(root.to_owned(), folder.to_owned())];
    while let Some((file, folder)) = files.pop() {
        let tokens = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| text.parse::<TokenStream>().ok());
        // What Cargo cannot read either, it reports itself.
        let Some(tokens) = tokens else { continue };
        let mut scan = Scan {
            file: &file,
            found: &mut found,
            modules: Vec::new(),
        };
        scan.tokens(tokens, &folder, None);
        files.extend(scan.modules);
    }
    found.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
    found.dedup_by(|a, b| (&a.file, a.line, a.what) == (&b.file, b.line, b.what));
    found
}

struct Scan<'a> {
    file: &'a Path,
    found: &'a mut Vec<Found>,
    /// The files of the modules it declares, with the folder of their own modules.
    modules: Vec<(PathBuf, PathBuf)>,
}

fn punct(token: Option<&TokenTree>, c: char) -> bool {
    matches!(token, Some(TokenTree::Punct(p)) if p.as_char() == c)
}

fn ident(token: Option<&TokenTree>) -> Option<String> {
    match token {
        Some(TokenTree::Ident(i)) => Some(i.to_string()),
        _ => None,
    }
}

impl Scan<'_> {
    /// Reads tokens; `folder` holds the files of modules declared here, and `path` is the module
    /// before a group (`slots::{generator, ...}`).
    fn tokens(&mut self, tokens: TokenStream, folder: &Path, path: Option<&str>) {
        let tokens: Vec<TokenTree> = tokens.into_iter().collect();
        let mut at = 0;
        // The name before `::`.
        let mut module = path.map(str::to_owned);
        while let Some(token) = tokens.get(at) {
            if punct(Some(token), '#')
                && let Some(TokenTree::Group(g)) = tokens.get(at + 1)
                && left_out(&g.stream())
            {
                at = after_item(&tokens, at + 2);
                module = path.map(str::to_owned);
                continue;
            }
            match token {
                TokenTree::Ident(name) => {
                    let name = name.to_string();
                    self.name(module.as_deref(), &name, token);
                    if name == "mod" {
                        at = self.module(&tokens, at, folder);
                        continue;
                    }
                    let qualifies =
                        punct(tokens.get(at + 1), ':') && punct(tokens.get(at + 2), ':');
                    if qualifies {
                        module = Some(name);
                        at += 3;
                        continue;
                    }
                }
                TokenTree::Group(g) => {
                    let group = (g.delimiter() == Delimiter::Brace).then_some(module.as_deref());
                    self.tokens(g.stream(), folder, group.flatten());
                }
                _ => {}
            }
            // Every item of a `use` group has the module before the group.
            module = path.map(str::to_owned);
            at += 1;
        }
    }

    /// Notes `name` when it is something missing.
    fn name(&mut self, module: Option<&str>, name: &str, token: &TokenTree) {
        let means = |n: &&str| match n.split_once("::") {
            Some((m, n)) => module == Some(m) && n == name,
            None => *n == name,
        };
        if let Some(missing) = MISSING.iter().find(|m| m.names.iter().any(means)) {
            self.found.push(Found {
                what: missing.what,
                name: name.to_owned(),
                file: self.file.to_owned(),
                line: token.span().start().line,
            });
        }
    }

    /// Reads `mod name;` or `mod name { ... }` at `at`; answers what follows.
    fn module(&mut self, tokens: &[TokenTree], at: usize, folder: &Path) -> usize {
        let Some(name) = ident(tokens.get(at + 1)) else {
            return at + 1;
        };
        let inside = folder.join(&name);
        match tokens.get(at + 2) {
            Some(TokenTree::Group(g)) => self.tokens(g.stream(), &inside, None),
            _ => {
                let files = [folder.join(format!("{name}.rs")), inside.join("mod.rs")];
                if let Some(file) = files.into_iter().find(|f| f.is_file()) {
                    self.modules.push((file, inside));
                }
            }
        }
        at + 3
    }
}

/// The index after the item (or statement, field, arm) that starts at `at`.
fn after_item(tokens: &[TokenTree], mut at: usize) -> usize {
    // More attributes of the same item.
    while punct(tokens.get(at), '#') {
        at += 2;
    }
    let first = ident(tokens.get(at));
    let first = if first.as_deref() == Some("pub") {
        let restricted = matches!(tokens.get(at + 1), Some(TokenTree::Group(_)));
        ident(tokens.get(at + 1 + usize::from(restricted)))
    } else {
        first
    };
    // These end with `;` even when they hold braces.
    let semicolon = matches!(first.as_deref(), Some("use" | "let" | "static" | "type"));
    while let Some(token) = tokens.get(at) {
        at += 1;
        let brace =
            matches!(token, TokenTree::Group(g) if g.delimiter() == Delimiter::Brace) && !semicolon;
        if brace || punct(Some(token), ';') || (punct(Some(token), ',') && !semicolon) {
            break;
        }
    }
    at
}

/// Whether an attribute is a `cfg` that is certainly off in a WebAssembly build.
fn left_out(attribute: &TokenStream) -> bool {
    let tokens: Vec<TokenTree> = attribute.clone().into_iter().collect();
    match tokens.as_slice() {
        [TokenTree::Ident(name), TokenTree::Group(g)] if name == "cfg" => {
            condition(g.stream()) == Some(false)
        }
        _ => false,
    }
}

/// The value of a `cfg` condition on `wasm32-wasip2`; none when it depends on something else.
fn condition(tokens: TokenStream) -> Option<bool> {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    match tokens.as_slice() {
        [TokenTree::Ident(name), TokenTree::Group(g)] => {
            let mut parts = vec![TokenStream::new()];
            for token in g.stream() {
                if punct(Some(&token), ',') {
                    parts.push(TokenStream::new());
                } else if let Some(part) = parts.last_mut() {
                    part.extend([token]);
                }
            }
            let values: Vec<Option<bool>> = parts
                .into_iter()
                .filter(|p| !p.is_empty())
                .map(condition)
                .collect();
            // `all` is off when one part is, `any` is on when one part is.
            let decides = match name.to_string().as_str() {
                "not" => return values.first().copied().flatten().map(|v| !v),
                "all" => false,
                "any" => true,
                _ => return None,
            };
            if values.contains(&Some(decides)) {
                Some(decides)
            } else if values.contains(&None) {
                None
            } else {
                Some(!decides)
            }
        }
        [TokenTree::Ident(name)] => match name.to_string().as_str() {
            "test" | "unix" | "windows" => Some(false),
            _ => None,
        },
        [
            TokenTree::Ident(name),
            TokenTree::Punct(_),
            TokenTree::Literal(value),
        ] => {
            let value = value.to_string();
            let value = value.trim_matches('"');
            match name.to_string().as_str() {
                "target_arch" => Some(value == "wasm32"),
                "target_family" => Some(value == "wasm"),
                "target_os" => Some(value == "wasi"),
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(files: &[(&str, &str)]) -> Vec<(String, usize)> {
        let dir = std::env::temp_dir().join(format!(
            "soulshale-wasm-scan-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        for (name, text) in files {
            let file = dir.join(name);
            let made = std::fs::create_dir_all(file.parent().unwrap_or(&dir))
                .and_then(|()| std::fs::write(&file, text));
            assert!(made.is_ok(), "{name}: {made:?}");
        }
        let found = scan(&dir.join("lib.rs"));
        let _ = std::fs::remove_dir_all(&dir);
        found.into_iter().map(|f| (f.name, f.line)).collect()
    }

    fn one(text: &str) -> Vec<(String, usize)> {
        names(&[("lib.rs", text)])
    }

    #[test]
    fn missing_things_are_found_by_their_usual_names() {
        let text = "use soulshale_plugin::slots::{self, ChunkGenerator};\n\
                    // provide_service is a comment\n\
                    const S: &str = \"find_service\";\n\
                    fn a() { slots::generator(\"x\", false, f)?; my::generator(); }\n\
                    fn b() { std::thread::spawn(|| std::net::TcpStream::connect(x)); }\n\
                    fn c() { spawn(); Command::new(\"x\"); services::register_economy(e); }\n";
        let expected = [
            ("ChunkGenerator", 1),
            ("generator", 4),
            ("TcpStream", 5),
            ("spawn", 5),
        ];
        let mut found = one(text);
        found.sort_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
        assert_eq!(found, expected.map(|(n, l)| (n.to_owned(), l)));
    }

    #[test]
    fn code_left_out_of_the_wasm_build_does_not_count() {
        let native = "#[cfg(not(target_arch = \"wasm32\"))]\n";
        let text = format!(
            "{native}use soulshale_plugin::{{provide_service}};\n\
             {native}mod native;\n\
             mod both;\n\
             #[cfg(all(feature = \"x\", not(target_family = \"wasm\")))]\n\
             pub fn a() {{ provide_service(); }}\n\
             #[cfg(test)]\n\
             mod tests {{ fn t() {{ thread::spawn(f); }} }}\n\
             #[cfg(any(feature = \"x\", unix))]\n\
             fn b() {{ find_service(); }}\n"
        );
        let found = names(&[
            ("lib.rs", &text),
            ("native.rs", "fn n() { provide_service(); }"),
            ("both.rs", "mod deep;"),
            ("both/deep.rs", "\nfn d() { withdraw_service(); }"),
        ]);
        assert_eq!(
            found,
            [
                ("withdraw_service".to_owned(), 2),
                ("find_service".to_owned(), 11)
            ]
        );
    }

    #[test]
    fn every_function_guests_do_not_get_is_named() {
        for (interface, function, _) in soulshale_wasm_gen::model::EXCLUDED {
            let area = interface.trim_start_matches("soulshale.");
            let named = MISSING.iter().flat_map(|m| m.names).any(|n| {
                *n == *function
                    || *n == format!("{area}::{function}")
                    || (*function == "*" && *n == format!("raw::{area}"))
            });
            assert!(named, "MISSING has no name for {interface}.{function}");
        }
    }
}
