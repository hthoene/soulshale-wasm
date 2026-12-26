//! The folders of other plugins a guest may read (`files.read.<folder>`), as `/plugins/<folder>`.
//!
//! Such a folder lies directly below the server's `plugins/` and is never the layer's own, which
//! holds the grants and the data of every guest. The layer opens it without following links and
//! checks what it opened, so nobody can put another folder in its place between the check and the
//! use. Inside it links are followed only while they stay in the folder, WASI refuses every write,
//! and only files and folders open ([`open_at`]).

use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use soulshale_wasm_manifest::{READ, read_folder};
use wasmtime::component::{HasData, Linker, Resource};
use wasmtime_wasi::filesystem::{Descriptor, Dir, WasiFilesystemCtxView, WasiFilesystemView as _};
use wasmtime_wasi::p2::bindings::filesystem::preopens;
#[cfg(unix)]
use wasmtime_wasi::p2::{FsError, bindings::filesystem::types::ErrorCode};
use wasmtime_wasi::{FsPerms, OpenMode};

use crate::state::State;

/// The open folders of an instance, each with its path in the guest.
pub type Folders = Arc<Vec<(Dir, String)>>;

/// Opens the folders the capabilities `granted` name; those that are not there are left out, and
/// `refused` hears of those it may not open. `layer` is the layer's own folder, `plugins/wasm`.
pub fn open(layer: &Path, granted: &[String], refused: impl Fn(&str)) -> Folders {
    let mut out = Vec::new();
    for name in granted.iter().filter_map(|c| read_folder(c)) {
        match open_one(layer, name) {
            Ok(Some(folder)) => out.push((
                Dir::new(folder, FsPerms::ReadOnly, OpenMode::READ, false),
                format!("/plugins/{name}"),
            )),
            Ok(None) => {}
            Err(why) => refused(&why),
        }
    }
    Arc::new(out)
}

/// The server's `plugins/`.
fn plugins(layer: &Path) -> Option<&Path> {
    let parent = layer.parent()?;
    Some(if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    })
}

/// Opens the folder `name` in `plugins/`; none when there is no such folder.
fn open_one(layer: &Path, name: &str) -> Result<Option<File>, String> {
    let Some(plugins) = plugins(layer) else {
        return Ok(None);
    };
    // By its exact name: a file system that ignores case or knows short names would open it by
    // others too, which the owner of the server did not read when granting this one.
    let entries = std::fs::read_dir(plugins).map_err(|e| format!("{}: {e}", plugins.display()))?;
    if !entries.flatten().any(|e| e.file_name() == name) {
        return Ok(None);
    }
    let path = plugins.join(name);
    let failed = |e: std::io::Error| {
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_symlink()) {
            format!("{} is a link, and links are not followed", path.display())
        } else {
            format!("{}: {e}", path.display())
        }
    };
    let folder = open_folder(&path).map_err(failed)?;
    if holds(&folder, &path, layer) {
        return Err(format!(
            "{} is the folder of the WebAssembly layer, which no plugin may read",
            path.display()
        ));
    }
    Ok(Some(folder))
}

/// Opens `path` below `dir` for reading, as WASI does, but refuses what is neither a file nor a
/// folder. Opening a pipe would wait for somebody who writes into it, and WASI cannot open
/// without waiting. The type is that of the open handle, so nobody can swap the file in between.
#[cfg(unix)]
pub fn open_at(
    dir: &Dir,
    path: &str,
    follow: bool,
    only_folder: bool,
) -> Result<Descriptor, FsError> {
    use rustix::fs::{FileType, OFlags, fcntl_setfl, fstat};
    let opened = walk(&dir.dir, path, follow)?;
    match FileType::from_raw_mode(fstat(&opened).map_err(std::io::Error::from)?.st_mode) {
        FileType::Directory => Ok(Descriptor::Dir(Dir::new(
            opened,
            FsPerms::ReadOnly,
            OpenMode::READ,
            false,
        ))),
        FileType::RegularFile if only_folder => Err(ErrorCode::NotDirectory.into()),
        FileType::RegularFile => {
            // From here on it is a file like one WASI opened.
            fcntl_setfl(&opened, OFlags::empty()).map_err(std::io::Error::from)?;
            Ok(Descriptor::File(wasmtime_wasi::filesystem::File::new(
                opened,
                FsPerms::ReadOnly,
                OpenMode::READ,
                false,
            )))
        }
        _ => Err(ErrorCode::NotPermitted.into()),
    }
}

/// Opens `path` below `root` name by name, without waiting and never above `root`: the system
/// follows no link and no `..`, both are resolved here.
#[cfg(unix)]
fn walk(root: &File, path: &str, follow: bool) -> Result<File, FsError> {
    use rustix::fs::{Mode, OFlags, openat, readlinkat};
    /// As many links and as long a path as Linux takes.
    const MAX_LINKS: usize = 40;
    const MAX_PATH: usize = 4096;
    /// The names of a path, the last one first; an empty one or `.` at the end asks for a folder.
    fn names(path: &[u8]) -> Result<Vec<Vec<u8>>, FsError> {
        match path {
            [] => Err(ErrorCode::NoEntry.into()),
            [b'/', ..] => Err(ErrorCode::NotPermitted.into()),
            _ if path.len() > MAX_PATH => Err(ErrorCode::NameTooLong.into()),
            _ => Ok(path.rsplit(|b| *b == b'/').map(<[u8]>::to_vec).collect()),
        }
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = flags | OFlags::NONBLOCK | OFlags::NOCTTY;
    // A folder on the way needs no right to list it, where the system can say so.
    #[cfg(target_os = "linux")]
    let on_the_way = flags | OFlags::DIRECTORY | OFlags::PATH;
    #[cfg(not(target_os = "linux"))]
    let on_the_way = flags | OFlags::DIRECTORY;

    let mut left = names(path.as_bytes())?;
    let mut links = 0;
    // The folders from `root` down to where the walk is.
    let mut below: Vec<File> = Vec::new();
    while let Some(name) = left.pop() {
        match name.as_slice() {
            b"" | b"." => continue,
            b".." => {
                if below.pop().is_none() {
                    return Err(ErrorCode::NotPermitted.into());
                }
                continue;
            }
            _ => {}
        }
        let here = below.last().unwrap_or(root);
        let last = left.is_empty();
        let flags = if last { file } else { on_the_way };
        match openat(here, name.as_slice(), flags, Mode::empty()) {
            Ok(opened) if last => return Ok(File::from(opened)),
            Ok(opened) => below.push(File::from(opened)),
            // Systems differ in what they answer for a link.
            Err(error) => match readlinkat(here, name.as_slice(), Vec::new()) {
                Ok(_) if last && !follow => return Err(ErrorCode::Loop.into()),
                Ok(target) => {
                    links += 1;
                    if links > MAX_LINKS {
                        return Err(ErrorCode::Loop.into());
                    }
                    left.extend(names(target.as_bytes())?);
                }
                Err(_) => return Err(std::io::Error::from(error).into()),
            },
        }
    }
    // The path ends with a folder the walk is in already.
    let here = below.last().unwrap_or(root);
    let folder = openat(here, ".", flags | OFlags::DIRECTORY, Mode::empty());
    Ok(File::from(folder.map_err(std::io::Error::from)?))
}

/// Opens a folder, never through a link.
#[cfg(unix)]
fn open_folder(path: &Path) -> std::io::Result<File> {
    use rustix::fs::{Mode, OFlags};
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Ok(File::from(rustix::fs::open(path, flags, Mode::empty())?))
}

/// Opens a folder, never through a link (or a junction).
#[cfg(windows)]
fn open_folder(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    // Without `FILE_SHARE_DELETE` nobody puts another folder in its place while it is open: WASI
    // finds the files in it by its path.
    let folder = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path)?;
    let found = folder.metadata()?;
    if !found.is_dir() || found.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(std::io::ErrorKind::NotADirectory.into());
    }
    Ok(folder)
}

/// Whether the open `folder` at `path` is the layer's own or has it inside, as with a
/// `plugins/wasm` that is a link itself. One that cannot be compared counts as it.
fn holds(folder: &File, path: &Path, layer: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let number = |m: &std::fs::Metadata| (m.dev(), m.ino());
        match (folder.metadata(), std::fs::metadata(layer)) {
            (Ok(a), Ok(b)) if number(&a) != number(&b) => {}
            _ => return true,
        }
    }
    #[cfg(not(unix))]
    let _ = folder;
    match (path.canonicalize(), layer.canonicalize()) {
        (Ok(path), Ok(layer)) => layer.starts_with(path),
        _ => true,
    }
}

/// The capabilities to read the folders there are.
pub fn readable(layer: &Path) -> Vec<String> {
    let entries = plugins(layer).and_then(|p| std::fs::read_dir(p).ok());
    let folders = entries.into_iter().flatten().flatten();
    folders
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| Some(format!("{READ}{}", e.file_name().to_str()?)))
        .filter(|c| read_folder(c).is_some())
        .collect()
}

/// The folders of a guest: its own of the WASI context, and those of other plugins.
struct Preopens<'a> {
    fs: WasiFilesystemCtxView<'a>,
    others: Folders,
}

struct HasPreopens;

impl HasData for HasPreopens {
    type Data<'a> = Preopens<'a>;
}

impl preopens::Host for Preopens<'_> {
    fn get_directories(&mut self) -> wasmtime::Result<Vec<(Resource<Descriptor>, String)>> {
        let mut all = preopens::Host::get_directories(&mut self.fs)?;
        for (dir, path) in self.others.iter() {
            let fd = self.fs.table.push(Descriptor::Dir(dir.clone()))?;
            all.push((fd, path.clone()));
        }
        Ok(all)
    }
}

/// Replaces the linker's `wasi:filesystem/preopens`.
pub fn link(linker: &mut Linker<State>) -> wasmtime::Result<()> {
    linker.allow_shadowing(true);
    let r = preopens::add_to_linker::<State, HasPreopens>(linker, |s| Preopens {
        others: Arc::clone(&s.others),
        fs: s.filesystem(),
    });
    linker.allow_shadowing(false);
    r
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "a test: a failed step fails it")]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// `plugins/` with the layer's folder and those of two plugins, in a folder of this process.
    fn server(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("wasm-others-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for folder in ["wasm/guest", "Guard", "store"] {
            std::fs::create_dir_all(root.join("plugins").join(folder)).expect("a folder");
        }
        root.join("plugins")
    }

    #[test]
    fn only_a_folder_below_plugins_opens() {
        let plugins = server("names");
        let layer = plugins.join("wasm");
        std::fs::write(plugins.join("file"), "x").expect("a file");
        let found = |name: &str| open_one(&layer, name).map(|f| f.is_some());
        assert_eq!(found("Guard"), Ok(true));
        // Another case is another name, on every file system.
        assert_eq!(found("guard"), Ok(false));
        assert_eq!(found("missing"), Ok(false));
        assert!(found("file").is_err());
        // Names no capability has, should one get here.
        for name in [
            "",
            ".",
            "..",
            "../plugins",
            "Guard/",
            "./Guard",
            "wasm/guest",
        ] {
            assert_eq!(found(name), Ok(false), "{name:?}");
        }
        assert!(found("wasm").is_err());
        let mut names = readable(&layer);
        names.sort();
        assert_eq!(names, ["files.read.Guard", "files.read.store"]);
        // A server started in its own folder has the relative path `plugins/wasm`, never none.
        assert_eq!(super::plugins(Path::new("wasm")), Some(Path::new(".")));
        let _ = std::fs::remove_dir_all(plugins.parent().expect("made above"));
    }

    #[cfg(unix)]
    #[test]
    fn no_link_leads_to_a_folder() {
        use std::os::unix::fs::symlink;
        let plugins = server("links");
        let layer = plugins.join("wasm");
        for (target, name) in [("wasm", "alias"), ("Guard", "other"), ("/etc", "etc")] {
            symlink(target, plugins.join(name)).expect("a link");
            let error = open_one(&layer, name).expect_err(name);
            assert!(error.contains("is a link"), "{error}");
        }
        // The layer's folder is a link itself, into the folder of another plugin or to it.
        std::fs::remove_dir_all(&layer).expect("it is there");
        for (target, folder) in [("store/wasm", "store"), ("wasm-files", "wasm-files")] {
            std::fs::create_dir_all(plugins.join(target)).expect("a folder");
            symlink(target, &layer).expect("a link");
            let error = open_one(&layer, folder).expect_err(folder);
            assert!(error.contains("no plugin may read"), "{error}");
            assert!(open_one(&layer, "Guard").is_ok_and(|f| f.is_some()));
            std::fs::remove_file(&layer).expect("the link");
        }
        let _ = std::fs::remove_dir_all(plugins.parent().expect("made above"));
    }
}
