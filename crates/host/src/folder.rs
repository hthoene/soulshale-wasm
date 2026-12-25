//! How much a guest keeps in its folder (`/data`): bytes and files up to the operator's limits.
//! What it writes is counted as it goes, on top of the last look at the folder; only when that
//! sum reaches a limit is the folder looked at again (what was replaced or deleted since does
//! not count). Reading and deleting always work.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use wasmtime::component::{HasData, Linker, Resource};
#[cfg(unix)]
use wasmtime_wasi::filesystem::Descriptor;
use wasmtime_wasi::filesystem::{WasiFilesystemCtxView, WasiFilesystemView as _};
use wasmtime_wasi::p2::bindings::filesystem::types::ErrorCode;
use wasmtime_wasi::p2::bindings::sync::filesystem::types as fs;
use wasmtime_wasi::p2::bindings::sync::io::streams;
use wasmtime_wasi::p2::{DynOutputStream, FsError, FsResult, OutputStream, Pollable, StreamError};

use crate::state::State;

/// The shortest time between two looks at a folder, and how many times longer than a look
/// itself it is (a folder with many files takes longer).
const PAUSE: Duration = Duration::from_secs(1);
const PAUSE_FACTOR: u32 = 20;

/// The folder of a guest.
#[derive(Debug)]
pub struct Folder {
    id: String,
    dir: PathBuf,
    max_bytes: u64,
    max_files: u64,
    used: Mutex<Used>,
}

/// What is in the folder at most.
#[derive(Debug, Default)]
struct Used {
    bytes: u64,
    files: u64,
    /// When the next look at the folder may be; none before the first.
    next: Option<Instant>,
    warned: bool,
}

/// The bytes and entries below a folder; links are not followed.
fn look(dir: &Path) -> (u64, u64) {
    let (mut bytes, mut files) = (0u64, 0u64);
    let mut open = vec![dir.to_owned()];
    while let Some(dir) = open.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            files += 1;
            match entry.metadata() {
                Ok(m) if m.is_dir() => open.push(entry.path()),
                Ok(m) => bytes = bytes.saturating_add(m.len()),
                Err(_) => {}
            }
        }
    }
    (bytes, files)
}

impl Folder {
    /// The folder `dir` of the guest `id` with its limits.
    pub fn new(id: &str, dir: PathBuf, max_bytes: u64, max_files: u64) -> Folder {
        Folder {
            id: id.to_owned(),
            dir,
            max_bytes,
            max_files,
            used: Mutex::default(),
        }
    }

    /// Counts `bytes` and `files` more; false when there is no room for them.
    fn take(&self, bytes: u64, files: u64) -> bool {
        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        let fits = |u: &Used| {
            u.bytes.saturating_add(bytes) <= self.max_bytes
                && u.files.saturating_add(files) <= self.max_files
        };
        let now = Instant::now();
        if used.next.is_none() || (!fits(&used) && used.next.is_some_and(|n| n <= now)) {
            (used.bytes, used.files) = look(&self.dir);
            let end = Instant::now();
            used.next = Some(end + PAUSE.max((end - now) * PAUSE_FACTOR));
        }
        if fits(&used) {
            used.bytes += bytes;
            used.files += files;
            return true;
        }
        if !std::mem::replace(&mut used.warned, true) {
            let (key, limit) = if used.bytes.saturating_add(bytes) > self.max_bytes {
                ("storage", format!("{} MiB", self.max_bytes >> 20))
            } else {
                ("files", format!("{} files", self.max_files))
            };
            crate::native::warn(&format!(
                "{id}: its folder {} is full ({limit}), so it cannot write more; delete what it \
                 does not need, or set `{key}` under [limits.{id}] in permissions.toml",
                self.dir.display(),
                id = self.id,
            ));
        }
        false
    }

    /// [`Folder::take`] as the result of a file operation.
    fn room(&self, bytes: u64, files: u64) -> FsResult<()> {
        if self.take(bytes, files) {
            Ok(())
        } else {
            Err(ErrorCode::Quota.into())
        }
    }
}

/// The failure of a stream whose folder is full.
#[derive(Debug)]
struct Full;

impl std::fmt::Display for Full {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the plugin's folder is full")
    }
}

impl std::error::Error for Full {}

/// A stream into a file whose bytes count.
struct Counted {
    stream: DynOutputStream,
    folder: Arc<Folder>,
}

#[async_trait::async_trait]
impl Pollable for Counted {
    async fn ready(&mut self) {
        self.stream.ready().await;
    }
}

#[async_trait::async_trait]
impl OutputStream for Counted {
    fn write(&mut self, bytes: Bytes) -> Result<(), StreamError> {
        if !self.folder.take(bytes.len() as u64, 0) {
            return Err(StreamError::LastOperationFailed(wasmtime::Error::new(Full)));
        }
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> Result<(), StreamError> {
        self.stream.flush()
    }

    fn check_write(&mut self) -> Result<usize, StreamError> {
        self.stream.check_write()
    }

    async fn cancel(&mut self) {
        self.stream.cancel().await;
    }
}

/// The files of a guest with their limits.
struct Files<'a> {
    fs: WasiFilesystemCtxView<'a>,
    folder: Arc<Folder>,
}

struct HasFiles;

impl HasData for HasFiles {
    type Data<'a> = Files<'a>;
}

/// Replaces the linker's `wasi:filesystem/types`.
pub fn link(linker: &mut Linker<State>) -> wasmtime::Result<()> {
    linker.allow_shadowing(true);
    let r = fs::add_to_linker::<State, HasFiles>(linker, |s| Files {
        folder: Arc::clone(&s.folder),
        fs: s.filesystem(),
    });
    linker.allow_shadowing(false);
    r
}

type Fd = Resource<fs::Descriptor>;

impl Files<'_> {
    /// How far `end` lies behind the end of a file.
    fn beyond(&mut self, fd: &Fd, end: u64) -> FsResult<u64> {
        let fd = Resource::new_borrow(fd.rep());
        let stat = fs::HostDescriptor::stat(&mut self.fs, fd)?;
        Ok(end.saturating_sub(stat.size))
    }

    fn counted(
        &mut self,
        stream: Resource<DynOutputStream>,
    ) -> FsResult<Resource<streams::OutputStream>> {
        let stream = self.fs.table.delete(stream).map_err(FsError::trap)?;
        let counted: DynOutputStream = Box::new(Counted {
            stream,
            folder: Arc::clone(&self.folder),
        });
        self.fs.table.push(counted).map_err(FsError::trap)
    }
}

impl fs::Host for Files<'_> {
    fn convert_error_code(&mut self, err: FsError) -> wasmtime::Result<fs::ErrorCode> {
        fs::Host::convert_error_code(&mut self.fs, err)
    }

    fn filesystem_error_code(
        &mut self,
        err: Resource<streams::Error>,
    ) -> wasmtime::Result<Option<fs::ErrorCode>> {
        if self.fs.table.get(&err)?.downcast_ref::<Full>().is_some() {
            return Ok(Some(fs::ErrorCode::Quota));
        }
        fs::Host::filesystem_error_code(&mut self.fs, err)
    }
}

/// Functions that go to WASI as they are.
macro_rules! pass {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {$(
        fn $name(&mut self, $($arg: $ty),*) -> $ret {
            fs::HostDescriptor::$name(&mut self.fs, $($arg),*)
        }
    )*};
}

impl fs::HostDescriptor for Files<'_> {
    pass! {
        advise(fd: Fd, offset: u64, len: u64, advice: fs::Advice) -> FsResult<()>;
        sync_data(fd: Fd) -> FsResult<()>;
        get_flags(fd: Fd) -> FsResult<fs::DescriptorFlags>;
        get_type(fd: Fd) -> FsResult<fs::DescriptorType>;
        set_times(fd: Fd, a: fs::NewTimestamp, m: fs::NewTimestamp) -> FsResult<()>;
        read(fd: Fd, len: u64, offset: u64) -> FsResult<(Vec<u8>, bool)>;
        read_directory(fd: Fd) -> FsResult<Resource<fs::DirectoryEntryStream>>;
        sync(fd: Fd) -> FsResult<()>;
        stat(fd: Fd) -> FsResult<fs::DescriptorStat>;
        stat_at(fd: Fd, flags: fs::PathFlags, path: String) -> FsResult<fs::DescriptorStat>;
        set_times_at(
            fd: Fd, flags: fs::PathFlags, path: String, a: fs::NewTimestamp, m: fs::NewTimestamp
        ) -> FsResult<()>;
        readlink_at(fd: Fd, path: String) -> FsResult<String>;
        remove_directory_at(fd: Fd, path: String) -> FsResult<()>;
        rename_at(fd: Fd, old: String, to: Fd, new: String) -> FsResult<()>;
        unlink_file_at(fd: Fd, path: String) -> FsResult<()>;
        read_via_stream(fd: Fd, offset: u64) -> FsResult<Resource<streams::InputStream>>;
        is_same_object(a: Fd, b: Fd) -> wasmtime::Result<bool>;
        metadata_hash(fd: Fd) -> FsResult<fs::MetadataHashValue>;
        metadata_hash_at(
            fd: Fd, flags: fs::PathFlags, path: String
        ) -> FsResult<fs::MetadataHashValue>;
    }

    fn drop(&mut self, fd: Fd) -> wasmtime::Result<()> {
        fs::HostDescriptor::drop(&mut self.fs, fd)
    }

    fn set_size(&mut self, fd: Fd, size: u64) -> FsResult<()> {
        let more = self.beyond(&fd, size)?;
        self.folder.room(more, 0)?;
        fs::HostDescriptor::set_size(&mut self.fs, fd, size)
    }

    fn write(&mut self, fd: Fd, buf: Vec<u8>, offset: u64) -> FsResult<u64> {
        let more = self.beyond(&fd, offset.saturating_add(buf.len() as u64))?;
        self.folder.room(more, 0)?;
        fs::HostDescriptor::write(&mut self.fs, fd, buf, offset)
    }

    fn write_via_stream(
        &mut self,
        fd: Fd,
        offset: u64,
    ) -> FsResult<Resource<streams::OutputStream>> {
        // The gap a stream that starts behind the end leaves; its bytes count as they come.
        let gap = self.beyond(&fd, offset)?;
        self.folder.room(gap, 0)?;
        let stream = fs::HostDescriptor::write_via_stream(&mut self.fs, fd, offset)?;
        self.counted(stream)
    }

    fn append_via_stream(&mut self, fd: Fd) -> FsResult<Resource<streams::OutputStream>> {
        let stream = fs::HostDescriptor::append_via_stream(&mut self.fs, fd)?;
        self.counted(stream)
    }

    fn open_at(
        &mut self,
        fd: Fd,
        path_flags: fs::PathFlags,
        path: String,
        open: fs::OpenFlags,
        flags: fs::DescriptorFlags,
    ) -> FsResult<Fd> {
        // The folder of another plugin; WASI refuses what asks to write there
        // before it opens anything.
        #[cfg(unix)]
        if let Descriptor::Dir(dir) = self.fs.table.get(&fd)?
            && dir.perms.write_not_permitted()
            && !open.contains(fs::OpenFlags::CREATE)
            && !open.contains(fs::OpenFlags::TRUNCATE)
            && !flags.contains(fs::DescriptorFlags::WRITE)
            && !flags.contains(fs::DescriptorFlags::FILE_INTEGRITY_SYNC)
            && !flags.contains(fs::DescriptorFlags::DATA_INTEGRITY_SYNC)
            && !flags.contains(fs::DescriptorFlags::REQUESTED_WRITE_SYNC)
        {
            let follow = path_flags.contains(fs::PathFlags::SYMLINK_FOLLOW);
            let only_folder = open.contains(fs::OpenFlags::DIRECTORY);
            let opened = crate::others::open_at(dir, &path, follow, only_folder)?;
            return Ok(self.fs.table.push(opened)?);
        }
        if open.contains(fs::OpenFlags::CREATE) && !self.folder.take(0, 1) {
            // A file that is there already needs no room.
            let dir = Resource::new_borrow(fd.rep());
            let there = fs::HostDescriptor::stat_at(&mut self.fs, dir, path_flags, path.clone());
            if there.is_err() {
                return Err(ErrorCode::Quota.into());
            }
        }
        fs::HostDescriptor::open_at(&mut self.fs, fd, path_flags, path, open, flags)
    }

    fn create_directory_at(&mut self, fd: Fd, path: String) -> FsResult<()> {
        self.folder.room(0, 1)?;
        fs::HostDescriptor::create_directory_at(&mut self.fs, fd, path)
    }

    fn link_at(
        &mut self,
        fd: Fd,
        flags: fs::PathFlags,
        old: String,
        to: Fd,
        new: String,
    ) -> FsResult<()> {
        self.folder.room(0, 1)?;
        fs::HostDescriptor::link_at(&mut self.fs, fd, flags, old, to, new)
    }

    fn symlink_at(&mut self, fd: Fd, src: String, dest: String) -> FsResult<()> {
        self.folder.room(0, 1)?;
        fs::HostDescriptor::symlink_at(&mut self.fs, fd, src, dest)
    }
}

impl fs::HostDirectoryEntryStream for Files<'_> {
    fn read_directory_entry(
        &mut self,
        stream: Resource<fs::DirectoryEntryStream>,
    ) -> FsResult<Option<fs::DirectoryEntry>> {
        fs::HostDirectoryEntryStream::read_directory_entry(&mut self.fs, stream)
    }

    fn drop(&mut self, stream: Resource<fs::DirectoryEntryStream>) -> wasmtime::Result<()> {
        fs::HostDirectoryEntryStream::drop(&mut self.fs, stream)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "a test: a failed step fails it")]
mod tests {
    use super::*;

    #[test]
    fn a_folder_takes_what_fits_and_sees_what_was_deleted() {
        let dir = std::env::temp_dir().join(format!("wasm-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).expect("a folder");
        std::fs::write(dir.join("sub/old"), vec![0; 600]).expect("a file");
        let folder = Folder::new("test", dir.clone(), 1000, 4);
        assert!(folder.take(400, 0), "600 bytes are there already");
        assert!(!folder.take(1, 0));
        assert!(folder.take(0, 2) && !folder.take(0, 1));
        // Nothing of that was written; the next look sees it.
        std::fs::remove_file(dir.join("sub/old")).expect("it is there");
        folder.used.lock().expect("no panic").next = Some(Instant::now());
        assert!(folder.take(900, 1));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
