//! The folder of the compiled code. That code runs as part of the server, so the folder and its
//! files are used only when nobody but the server's user (and the system's administrators) can
//! write them.

use std::fs::{File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::native;

#[cfg(unix)]
use unix as system;
#[cfg(windows)]
use windows as system;

pub use system::private_folder;

/// Whether the folder may be used; makes it, and closes it for others where it can.
pub fn usable(dir: &Path) -> bool {
    let _ = std::fs::create_dir_all(dir);
    system::close(dir);
    let usable = private_folder(dir);
    static SAID: AtomicBool = AtomicBool::new(false);
    if !usable && !SAID.swap(true, Ordering::Relaxed) {
        native::warn(&format!(
            "other users can write {}, so compiled code is not kept there and every start \
             compiles the plugins again; make it writable only for the server's user",
            dir.display()
        ));
    }
    usable
}

/// The content of a file nobody else could have written.
pub fn read(path: &Path) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    if !system::private(&file) {
        native::warn(&format!(
            "other users could write {}, so its plugin is compiled again",
            path.display()
        ));
        return None;
    }
    let mut out = Vec::new();
    file.read_to_end(&mut out).ok()?;
    Some(out)
}

/// Writes a file whole, for the server's user only.
pub fn write(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let _ = std::fs::remove_file(&tmp);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let written = options.open(&tmp).and_then(|mut f| f.write_all(data));
    let done = written.and_then(|()| std::fs::rename(&tmp, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

/// Owner and mode.
#[cfg(unix)]
mod unix {
    use std::fs::{File, Metadata, Permissions};
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    use std::path::Path;

    fn only_ours(meta: &Metadata) -> bool {
        let ours = [0, rustix::process::geteuid().as_raw()].contains(&meta.uid());
        ours && meta.mode() & 0o022 == 0
    }

    /// Whether only the server's user can write the folder.
    pub fn private_folder(dir: &Path) -> bool {
        std::fs::metadata(dir).is_ok_and(|m| only_ours(&m))
    }

    /// Whether only the server's user can write the file.
    pub fn private(file: &File) -> bool {
        file.metadata().is_ok_and(|m| only_ours(&m))
    }

    /// Closes the folder for others.
    pub fn close(dir: &Path) {
        let _ = std::fs::set_permissions(dir, Permissions::from_mode(0o700));
    }
}

/// Owner and access list. A folder inherits the list of the folder above it, which often lets
/// every user write (`C:\\`), and so do its files.
#[cfg(windows)]
pub mod windows {
    use core::ffi::c_void;
    use std::fs::File;
    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::io::AsRawHandle as _;
    use std::path::Path;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_SUCCESS, GENERIC_ALL, GENERIC_WRITE, HANDLE, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetNamedSecurityInfoW, GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
        SetNamedSecurityInfoW,
    };
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
        GetSecurityDescriptorDacl, GetTokenInformation, INHERIT_ONLY_ACE, IsWellKnownSid,
        OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        PSID, TOKEN_QUERY, TOKEN_USER, TokenUser, WinBuiltinAdministratorsSid,
        WinCreatorOwnerRightsSid, WinLocalSystemSid,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_APPEND_DATA, FILE_DELETE_CHILD, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA,
        FILE_WRITE_EA, WRITE_DAC, WRITE_OWNER,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    use crate::native;

    /// The rights that change a file, a folder or who may change it.
    const WRITES: u32 = GENERIC_ALL
        | GENERIC_WRITE
        | FILE_WRITE_DATA
        | FILE_APPEND_DATA
        | FILE_WRITE_EA
        | FILE_WRITE_ATTRIBUTES
        | FILE_DELETE_CHILD
        | DELETE
        | WRITE_DAC
        | WRITE_OWNER;

    /// The entry types of an access list whose layout and meaning this knows.
    const ALLOWED: u8 = 0;
    const DENIED: u8 = 1;

    /// Memory of the system's, freed with `LocalFree`.
    struct Local(*mut c_void);

    impl Drop for Local {
        fn drop(&mut self) {
            // SAFETY: the system allocated it for its caller, who frees it once.
            unsafe { LocalFree(self.0) };
        }
    }

    /// The user the server runs as.
    struct User(Vec<u64>);

    impl User {
        fn current() -> Option<User> {
            let mut token: HANDLE = null_mut();
            // SAFETY: the pseudo handle of this process and a place for the token.
            if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
                return None;
            }
            let mut len = 0;
            // SAFETY: asks for the size only.
            unsafe { GetTokenInformation(token, TokenUser, null_mut(), 0, &raw mut len) };
            let mut user = vec![0u64; (len as usize).div_ceil(8)];
            // SAFETY: the buffer holds `len` bytes and is aligned for `TOKEN_USER`.
            let ok = unsafe {
                GetTokenInformation(
                    token,
                    TokenUser,
                    user.as_mut_ptr().cast(),
                    len,
                    &raw mut len,
                )
            };
            // SAFETY: opened above.
            unsafe { CloseHandle(token) };
            (ok != 0 && len as usize >= size_of::<TOKEN_USER>()).then_some(User(user))
        }

        fn sid(&self) -> PSID {
            // SAFETY: `current` filled the buffer with a `TOKEN_USER`.
            unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
        }

        /// Whether the account is this user or one that can change every file anyway.
        ///
        /// # Safety
        /// `sid` points to a valid SID.
        unsafe fn trusts(&self, sid: PSID) -> bool {
            // SAFETY: both are valid.
            unsafe {
                EqualSid(sid, self.sid()) != 0
                    || IsWellKnownSid(sid, WinLocalSystemSid) != 0
                    || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
            }
        }
    }

    /// Whether `owner` is trusted and `acl` lets only trusted accounts write.
    ///
    /// # Safety
    /// Both are null or valid.
    unsafe fn only_ours(owner: PSID, acl: *const ACL) -> bool {
        // Without a list everybody may do everything.
        if owner.is_null() || acl.is_null() {
            return false;
        }
        let Some(user) = User::current() else {
            return false;
        };
        // SAFETY: valid (the caller).
        if !unsafe { user.trusts(owner) } {
            return false;
        }
        // SAFETY: as above.
        let count = unsafe { (*acl).AceCount };
        (0..u32::from(count)).all(|i| {
            let mut ace: *mut c_void = null_mut();
            // SAFETY: the list has an entry `i`.
            if unsafe { GetAce(acl, i, &raw mut ace) } == 0 {
                return false;
            }
            // SAFETY: every entry starts with its header.
            let header = unsafe { *ace.cast::<ACE_HEADER>() };
            if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 || header.AceType == DENIED {
                return true;
            }
            if header.AceType != ALLOWED {
                return false;
            }
            let allowed = ace.cast::<ACCESS_ALLOWED_ACE>();
            // SAFETY: the layout of this type of entry; its SID starts at `SidStart`.
            let (mask, sid) = unsafe { ((*allowed).Mask, &raw mut (*allowed).SidStart) };
            // SAFETY: as above.
            mask & WRITES == 0
                || unsafe {
                    user.trusts(sid.cast())
                        || IsWellKnownSid(sid.cast(), WinCreatorOwnerRightsSid) != 0
                }
        })
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    /// Whether only the server's user can write the folder.
    pub fn private_folder(dir: &Path) -> bool {
        let (mut owner, mut acl): (PSID, *mut ACL) = (null_mut(), null_mut());
        let mut all: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: a path that ends with a zero and places for the results.
        let e = unsafe {
            GetNamedSecurityInfoW(
                wide(dir).as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &raw mut owner,
                null_mut(),
                &raw mut acl,
                null_mut(),
                &raw mut all,
            )
        };
        let _all = Local(all);
        // SAFETY: they point into `all`.
        e == ERROR_SUCCESS && unsafe { only_ours(owner, acl) }
    }

    /// Whether only the server's user can write the file.
    pub fn private(file: &File) -> bool {
        let (mut owner, mut acl): (PSID, *mut ACL) = (null_mut(), null_mut());
        let mut all: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: an open file and places for the results.
        let e = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &raw mut owner,
                null_mut(),
                &raw mut acl,
                null_mut(),
                &raw mut all,
            )
        };
        let _all = Local(all);
        // SAFETY: they point into `all`.
        e == ERROR_SUCCESS && unsafe { only_ours(owner, acl) }
    }

    /// Closes the folder for others when they can write it. What was compiled until then may be
    /// theirs, so it goes.
    pub fn close(dir: &Path) {
        if private_folder(dir) {
            return;
        }
        let closed = own_list().is_some_and(|list| set_list(dir, &list));
        if !closed || !private_folder(dir) {
            return;
        }
        let mut removed = 0;
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let compiled = path
                .extension()
                .is_some_and(|e| e == "cwasm" || e == "sha256");
            if compiled && std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        if removed > 0 {
            native::warn(&format!(
                "other users could write {}, so the plugins are compiled again; only the \
                 server's user can write it now",
                dir.display()
            ));
        }
    }

    /// The access list that lets in only the server's user, the system and the administrators.
    fn own_list() -> Option<String> {
        let user = User::current()?;
        let mut text: *mut u16 = null_mut();
        // SAFETY: a valid SID and a place for its text.
        if unsafe { ConvertSidToStringSidW(user.sid(), &raw mut text) } == 0 {
            return None;
        }
        let _text = Local(text.cast());
        // SAFETY: a text that ends with a zero.
        let sid = unsafe {
            let len = (0..).take_while(|i| *text.add(*i) != 0).count();
            String::from_utf16_lossy(core::slice::from_raw_parts(text, len))
        };
        Some(format!(
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{sid})"
        ))
    }

    /// Gives a file or folder an access list of its own; whether that worked.
    pub fn set_list(path: &Path, list: &str) -> bool {
        let list: Vec<u16> = list.encode_utf16().chain([0]).collect();
        let mut all: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: a text that ends with a zero and a place for the result.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                list.as_ptr(),
                SDDL_REVISION_1,
                &raw mut all,
                null_mut(),
            )
        };
        if ok == 0 {
            return false;
        }
        let _all = Local(all);
        let (mut present, mut acl, mut default) = (0, null_mut(), 0);
        // SAFETY: the descriptor made above and places for the results.
        let ok = unsafe {
            GetSecurityDescriptorDacl(all, &raw mut present, &raw mut acl, &raw mut default)
        };
        if ok == 0 || present == 0 {
            return false;
        }
        // SAFETY: a path that ends with a zero and the list, which lives in `all`.
        let e = unsafe {
            SetNamedSecurityInfoW(
                wide(path).as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                acl,
                null(),
            )
        };
        e == ERROR_SUCCESS
    }
}
