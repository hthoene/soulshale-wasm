//! `plugins/wasm/files.toml`: which file runs under which plugin id. A plugin names its id
//! itself, and its grants and its folder go by that id, so they belong to the file that had the
//! id first; another file gets them only when the operator says so (`/wasm approve`).

use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item, Table, value};

const HEAD: &str = "\
# Written by the layer: the file of each plugin id. What is granted to an id in permissions.toml
# and its folder belong to that file and its new versions; `/wasm approve` gives them to another.
";

/// A file that waits for the operator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    /// The id it wants.
    pub id: String,
    /// The file.
    pub path: PathBuf,
    /// The SHA-256 of what was refused.
    pub sha256: String,
}

/// The files of the ids.
#[derive(Debug)]
pub struct Files {
    path: PathBuf,
    doc: DocumentMut,
    /// The layer never wrote the file before: what runs now ran before it kept records.
    first: bool,
    /// The files refused since the start, by [`stem`].
    pub waiting: Vec<Waiting>,
}

/// What there is to a file that wants an id.
#[derive(Clone, Copy, Debug)]
pub struct Claim<'a> {
    /// The id.
    pub id: &'a str,
    /// The file.
    pub path: &'a Path,
    /// Its SHA-256.
    pub sha256: &'a str,
    /// Whether the id has grants or a folder with content.
    pub owns: bool,
    /// The other plugin files, by name without their extension.
    pub others: &'a [String],
    /// Whether every new content needs the operator (`on-update = "ask"`).
    pub ask: bool,
}

/// The name of a file without its extension.
pub fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// A file's name without its version (`shop-1.2.0`, `shop_v2`, `Shop (1)` → `shop`).
fn base(stem: &str) -> String {
    let mut end = stem.len();
    let mut before = false;
    for (i, c) in stem.char_indices() {
        let separator = matches!(c, '-' | '_' | '.' | ' ' | '+' | '(');
        if separator && i > 0 {
            let rest = stem[i..].trim_start_matches(['-', '_', '.', ' ', '+', '(']);
            let rest = rest.strip_prefix(['v', 'V']).unwrap_or(rest);
            if rest.starts_with(|c: char| c.is_ascii_digit()) && !before {
                end = i;
                break;
            }
        }
        before = separator;
    }
    stem[..end].to_lowercase()
}

impl Files {
    /// Reads the file.
    pub fn load(dir: &Path) -> Files {
        let path = dir.join("files.toml");
        let text = std::fs::read_to_string(&path);
        let first = text
            .as_ref()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        let text = text.unwrap_or_default();
        let entries = text.strip_prefix(HEAD).unwrap_or(&text);
        let doc = entries.parse().unwrap_or_else(|e| {
            let e = crate::perms::broken(entries, &e);
            crate::native::warn(&format!("{}: {e}", path.display()));
            DocumentMut::new()
        });
        Files {
            path,
            doc,
            first,
            waiting: Vec::new(),
        }
    }

    /// The name and SHA-256 of the file that has `id`.
    fn owner(&self, id: &str) -> Option<(String, String)> {
        let entry = self.doc.get(id)?;
        let text = |key| entry.get(key).and_then(Item::as_str).map(str::to_owned);
        Some((text("file")?, text("sha256")?))
    }

    /// The name of the file that has `id`, without its extension.
    pub fn file_of(&self, id: &str) -> Option<String> {
        self.owner(id).map(|(file, _)| file)
    }

    /// Whether the file may run under the id, which is its own from then on; else why not and
    /// what the operator can do.
    pub fn claim(&mut self, c: &Claim<'_>) -> Result<(), String> {
        let name = stem(c.path);
        self.waiting.retain(|w| w.path != c.path);
        let owner = self.owner(c.id);
        let refused = match &owner {
            Some((_, sha256)) if sha256 == c.sha256 => None,
            Some((file, _)) if base(file) != base(&name) => Some(format!(
                "the id `{}` belongs to the file {file}.wasm; with the id this file would get",
                c.id
            )),
            Some(_) if c.ask => Some(format!(
                "the file changed and `on-update = \"ask\"` is set; with the id `{}` it keeps",
                c.id
            )),
            Some(_) => None,
            // Nobody had the id yet: the file named like it goes first.
            None if base(&name) == base(c.id) => None,
            None if c.others.iter().any(|o| base(o) == base(c.id)) => Some(format!(
                "it uses the id `{}`, and another file is named like that; with the id it gets",
                c.id
            )),
            None if c.owns && !self.first => Some(format!(
                "the id `{}` was used before by another file; with the id it gets",
                c.id
            )),
            None => None,
        };
        if let Some(why) = refused {
            self.waiting.push(Waiting {
                id: c.id.to_owned(),
                path: c.path.to_owned(),
                sha256: c.sha256.to_owned(),
            });
            return Err(why);
        }
        if owner != Some((name.clone(), c.sha256.to_owned())) {
            // Where nothing can be written, the record lasts until the next start.
            if let Err(e) = self.set(c.id, &name, c.sha256) {
                crate::native::warn(&e);
            }
        }
        Ok(())
    }

    /// Gives the id of a waiting file to it.
    pub fn approve(&mut self, w: &Waiting) -> Result<(), String> {
        self.set(&w.id, &stem(&w.path), &w.sha256)?;
        self.waiting.retain(|x| x.path != w.path);
        Ok(())
    }

    fn set(&mut self, id: &str, file: &str, sha256: &str) -> Result<(), String> {
        let mut entry = Table::new();
        entry["file"] = value(file);
        entry["sha256"] = value(sha256);
        self.doc.insert(id, Item::Table(entry));
        std::fs::write(&self.path, format!("{HEAD}{}", self.doc))
            .map_err(|e| format!("{}: {e}", self.path.display()))
    }

    /// The start is over: from now on an unknown file with a known id is a new one.
    pub fn started(&mut self) {
        if std::mem::take(&mut self.first) && !self.path.exists() {
            let _ = std::fs::write(&self.path, HEAD);
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "a test: a failed step fails it")]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_not_part_of_a_name() {
        for name in [
            "shop",
            "Shop-1.2.0",
            "shop_v2",
            "shop (1)",
            "shop-v1.0-beta",
        ] {
            assert_eq!(base(name), "shop", "{name}");
        }
        assert_eq!(base("shop-admin-3"), "shop-admin");
        assert_eq!(base("2fa"), "2fa");
        assert_eq!(base("world2"), "world2");
    }

    #[test]
    fn an_id_belongs_to_its_file() {
        let dir = std::env::temp_dir().join(format!("wasm-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a folder");
        let claim = |files: &mut Files, id: &str, name: &str, sha: &str, owns, ask| {
            files.claim(&Claim {
                id,
                path: &dir.join(format!("{name}.wasm")),
                sha256: sha,
                owns,
                others: &["guard".to_owned()],
                ask,
            })
        };
        // The first start: what has grants keeps them, whatever its file is called.
        let mut files = Files::load(&dir);
        assert_eq!(
            claim(&mut files, "shop", "my-store", "1", true, false),
            Ok(())
        );
        files.started();
        let mut files = Files::load(&dir);
        // The same file, renamed, and a new version of it.
        assert_eq!(claim(&mut files, "shop", "store", "1", true, false), Ok(()));
        assert_eq!(
            claim(&mut files, "shop", "store-2.0", "2", true, false),
            Ok(())
        );
        assert!(claim(&mut files, "shop", "store-2.1", "3", true, true).is_err());
        // Another file: only with the operator, and what was seen.
        assert!(claim(&mut files, "shop", "other", "4", true, false).is_err());
        let waiting = files.waiting.last().cloned().expect("it waits");
        files.approve(&waiting).expect("it is written");
        let mut files = Files::load(&dir);
        assert_eq!(claim(&mut files, "shop", "other", "4", true, true), Ok(()));
        assert!(claim(&mut files, "shop", "store-2.0", "2", true, false).is_err());
        // Ids without a record: with grants from before only for the file named like them.
        assert!(claim(&mut files, "bank", "evil", "5", true, false).is_err());
        assert_eq!(
            claim(&mut files, "bank", "bank-1.0", "6", true, false),
            Ok(())
        );
        assert_eq!(claim(&mut files, "new", "any", "7", false, false), Ok(()));
        assert!(claim(&mut files, "guard", "any2", "8", false, false).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
