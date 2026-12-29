//! Exposes a `Vault` as a drive through the FUSE 2 API.
//!
//! The FUSE library (WinFsp on Windows, libfuse 2 elsewhere) is loaded at run
//! time, so no SDK or headers are needed to build. Struct layouts follow
//! `fuse_operations` from FUSE 2.8 and the WinFsp variants of stat/statvfs.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

use libloading::Library;

use crate::container::{FsError, Vault};

#[cfg(windows)]
mod sys {
    pub type Mode = u32;
    pub type Id = u32;
    pub type Off = i64;

    #[repr(C)]
    pub struct Timespec {
        sec: i64,
        nsec: i64,
    }

    #[repr(C)]
    #[allow(non_camel_case_types)]
    pub struct stat {
        st_dev: u32,
        st_ino: u64,
        pub st_mode: Mode,
        pub st_nlink: u16,
        st_uid: Id,
        st_gid: Id,
        st_rdev: u32,
        pub st_size: Off,
        st_atim: Timespec,
        st_mtim: Timespec,
        st_ctim: Timespec,
        st_blksize: i32,
        st_blocks: i64,
        st_birthtim: Timespec,
    }

    #[repr(C)]
    #[allow(non_camel_case_types)]
    pub struct statvfs {
        pub f_bsize: u64,
        pub f_frsize: u64,
        pub f_blocks: u64,
        pub f_bfree: u64,
        pub f_bavail: u64,
        pub f_files: u64,
        pub f_ffree: u64,
        pub f_favail: u64,
        f_fsid: u64,
        f_flag: u64,
        pub f_namemax: u64,
    }
}

#[cfg(unix)]
mod sys {
    pub use libc::{gid_t as Id, mode_t as Mode, off_t as Off, stat, statvfs};
}

use sys::{Id, Mode, Off};

type Filler = unsafe extern "C" fn(*mut c_void, *const c_char, *const sys::stat, Off) -> c_int;
type PathFn = unsafe extern "C" fn(*const c_char) -> c_int;
type PathPathFn = unsafe extern "C" fn(*const c_char, *const c_char) -> c_int;
type PathModeFn = unsafe extern "C" fn(*const c_char, Mode) -> c_int;
type PathInfoFn = unsafe extern "C" fn(*const c_char, *mut c_void) -> c_int;
type SyncFn = unsafe extern "C" fn(*const c_char, c_int, *mut c_void) -> c_int;

/// `struct fuse_operations`. Callbacks we never provide are plain null slots.
#[repr(C)]
struct Operations {
    getattr: unsafe extern "C" fn(*const c_char, *mut sys::stat) -> c_int,
    readlink: usize,
    getdir: usize,
    mknod: usize,
    mkdir: PathModeFn,
    unlink: PathFn,
    rmdir: PathFn,
    symlink: usize,
    rename: PathPathFn,
    link: usize,
    chmod: PathModeFn,
    chown: unsafe extern "C" fn(*const c_char, Id, Id) -> c_int,
    truncate: unsafe extern "C" fn(*const c_char, Off) -> c_int,
    utime: usize,
    open: PathInfoFn,
    read: unsafe extern "C" fn(*const c_char, *mut u8, usize, Off, *mut c_void) -> c_int,
    write: unsafe extern "C" fn(*const c_char, *const u8, usize, Off, *mut c_void) -> c_int,
    statfs: unsafe extern "C" fn(*const c_char, *mut sys::statvfs) -> c_int,
    flush: PathInfoFn,
    release: PathInfoFn,
    fsync: SyncFn,
    setxattr: usize,
    getxattr: usize,
    listxattr: usize,
    removexattr: usize,
    opendir: PathInfoFn,
    readdir: unsafe extern "C" fn(*const c_char, *mut c_void, Filler, Off, *mut c_void) -> c_int,
    releasedir: PathInfoFn,
    fsyncdir: SyncFn,
    init: usize,
    destroy: usize,
    access: unsafe extern "C" fn(*const c_char, c_int) -> c_int,
    create: unsafe extern "C" fn(*const c_char, Mode, *mut c_void) -> c_int,
    ftruncate: unsafe extern "C" fn(*const c_char, Off, *mut c_void) -> c_int,
    fgetattr: unsafe extern "C" fn(*const c_char, *mut sys::stat, *mut c_void) -> c_int,
    lock: usize,
    utimens: PathInfoFn,
    bmap: usize,
    flags: u32,
    ioctl: usize,
}

static OPERATIONS: Operations = Operations {
    getattr: op_getattr,
    readlink: 0,
    getdir: 0,
    mknod: 0,
    mkdir: op_mkdir,
    unlink: op_unlink,
    rmdir: op_rmdir,
    symlink: 0,
    rename: op_rename,
    link: 0,
    chmod: op_chmod,
    chown: op_chown,
    truncate: op_truncate,
    utime: 0,
    open: op_ok_info,
    read: op_read,
    write: op_write,
    statfs: op_statfs,
    flush: op_ok_info,
    release: op_ok_info,
    fsync: op_ok_sync,
    setxattr: 0,
    getxattr: 0,
    listxattr: 0,
    removexattr: 0,
    opendir: op_ok_info,
    readdir: op_readdir,
    releasedir: op_ok_info,
    fsyncdir: op_ok_sync,
    init: 0,
    destroy: 0,
    access: op_access,
    create: op_create,
    ftruncate: op_ftruncate,
    fgetattr: op_fgetattr,
    lock: 0,
    utimens: op_ok_info,
    bmap: 0,
    flags: 0,
    ioctl: 0,
};

/// A worker process serves exactly one vault.
static VAULT: OnceLock<Mutex<Vault>> = OnceLock::new();

fn vault() -> MutexGuard<'static, Vault> {
    VAULT
        .get()
        .expect("vault is set before FUSE starts")
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn code(result: Result<(), FsError>) -> c_int {
    match result {
        Ok(()) => 0,
        Err(e) => -match e {
            FsError::NotFound => libc::ENOENT,
            FsError::Exists => libc::EEXIST,
            FsError::NotDir => libc::ENOTDIR,
            FsError::IsDir => libc::EISDIR,
            FsError::NotEmpty => libc::ENOTEMPTY,
            FsError::Invalid => libc::EINVAL,
            FsError::NoSpace => libc::ENOSPC,
            FsError::Io => libc::EIO,
        },
    }
}

/// # Safety
/// `p` must be a valid NUL-terminated string that outlives the callback.
unsafe fn text<'a>(p: *const c_char) -> Result<&'a str, FsError> {
    if p.is_null() {
        return Err(FsError::Invalid);
    }
    CStr::from_ptr(p).to_str().map_err(|_| FsError::Invalid)
}

fn offset(value: Off) -> Result<u64, FsError> {
    u64::try_from(value).map_err(|_| FsError::Invalid)
}

unsafe extern "C" fn op_getattr(path: *const c_char, out: *mut sys::stat) -> c_int {
    code(text(path).and_then(|p| {
        let attr = vault().getattr(p)?;
        std::ptr::write_bytes(out, 0, 1);
        let st = &mut *out;
        if attr.is_dir {
            st.st_mode = 0o40755;
            st.st_nlink = 2;
        } else {
            st.st_mode = 0o100644;
            st.st_nlink = 1;
            st.st_size = attr.size as Off;
        }
        // Windows gets the owner from the uid/gid mount options instead.
        #[cfg(unix)]
        {
            st.st_uid = libc::getuid();
            st.st_gid = libc::getgid();
        }
        Ok(())
    }))
}

unsafe extern "C" fn op_fgetattr(p: *const c_char, out: *mut sys::stat, _: *mut c_void) -> c_int {
    op_getattr(p, out)
}

unsafe extern "C" fn op_readdir(
    path: *const c_char,
    buf: *mut c_void,
    filler: Filler,
    _offset: Off,
    _info: *mut c_void,
) -> c_int {
    code(text(path).and_then(|p| {
        let vault = vault();
        let children = vault.readdir(p)?;
        for name in [".", ".."].into_iter().chain(children.iter().map(String::as_str)) {
            let name = CString::new(name).map_err(|_| FsError::Invalid)?;
            if filler(buf, name.as_ptr(), std::ptr::null(), 0) != 0 {
                break;
            }
        }
        Ok(())
    }))
}

unsafe extern "C" fn op_read(
    path: *const c_char,
    buf: *mut u8,
    size: usize,
    off: Off,
    _info: *mut c_void,
) -> c_int {
    let mut count = 0;
    let result = text(path).and_then(|p| {
        let vault = vault();
        let data = vault.read(p, offset(off)?, size.min(c_int::MAX as usize))?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), buf, data.len());
        count = data.len() as c_int;
        Ok(())
    });
    if result.is_ok() { count } else { code(result) }
}

unsafe extern "C" fn op_write(
    path: *const c_char,
    buf: *const u8,
    size: usize,
    off: Off,
    _info: *mut c_void,
) -> c_int {
    if size == 0 {
        return 0;
    }
    let size = size.min(c_int::MAX as usize);
    let result = text(path)
        .and_then(|p| vault().write(p, offset(off)?, std::slice::from_raw_parts(buf, size)));
    if result.is_ok() { size as c_int } else { code(result) }
}

unsafe extern "C" fn op_truncate(path: *const c_char, len: Off) -> c_int {
    code(text(path).and_then(|p| vault().truncate(p, offset(len)?)))
}

unsafe extern "C" fn op_ftruncate(path: *const c_char, len: Off, _: *mut c_void) -> c_int {
    op_truncate(path, len)
}

unsafe extern "C" fn op_create(path: *const c_char, _: Mode, _: *mut c_void) -> c_int {
    code(text(path).and_then(|p| vault().create_file(p)))
}

unsafe extern "C" fn op_mkdir(path: *const c_char, _: Mode) -> c_int {
    code(text(path).and_then(|p| vault().mkdir(p)))
}

unsafe extern "C" fn op_unlink(path: *const c_char) -> c_int {
    code(text(path).and_then(|p| vault().unlink(p)))
}

unsafe extern "C" fn op_rmdir(path: *const c_char) -> c_int {
    code(text(path).and_then(|p| vault().rmdir(p)))
}

unsafe extern "C" fn op_rename(old: *const c_char, new: *const c_char) -> c_int {
    code(text(old).and_then(|o| vault().rename(o, text(new)?)))
}

unsafe extern "C" fn op_statfs(_path: *const c_char, out: *mut sys::statvfs) -> c_int {
    const BLOCK: u64 = 4096;
    let vault = vault();
    let used = vault.used_bytes() / BLOCK;
    let max = vault.max_bytes();
    let (total, free) = if matches!(vault.mode(), "fixed" | "capped") && max > 0 {
        let total = (max / BLOCK).max(1);
        (total, total.saturating_sub(used))
    } else {
        let free = crate::platform::disk_free(&vault.host_dir()).unwrap_or(0) / BLOCK;
        (used + free, free)
    };

    std::ptr::write_bytes(out, 0, 1);
    let st = &mut *out;
    st.f_bsize = BLOCK as _;
    st.f_frsize = BLOCK as _;
    st.f_blocks = total as _;
    st.f_bfree = free as _;
    st.f_bavail = free as _;
    st.f_files = 10000;
    st.f_ffree = 10000;
    st.f_favail = 10000;
    st.f_namemax = 255;
    0
}

// Permissions and owners are not stored in the container. Unix tools such as mv
// and sed -i set them routinely and would report errors, so there the change is
// accepted and has no effect, like on a FAT drive mounted with "quiet".
const IGNORED_CHANGE: c_int = if cfg!(windows) { -libc::EROFS } else { 0 };

unsafe extern "C" fn op_chmod(_: *const c_char, _: Mode) -> c_int {
    IGNORED_CHANGE
}

unsafe extern "C" fn op_chown(_: *const c_char, _: Id, _: Id) -> c_int {
    IGNORED_CHANGE
}

unsafe extern "C" fn op_ok_info(_: *const c_char, _: *mut c_void) -> c_int {
    0
}

unsafe extern "C" fn op_ok_sync(_: *const c_char, _: c_int, _: *mut c_void) -> c_int {
    0
}

unsafe extern "C" fn op_access(_: *const c_char, _: c_int) -> c_int {
    0
}

#[cfg(windows)]
fn library_candidates() -> Vec<PathBuf> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY};
    let dll = if cfg!(target_arch = "aarch64") {
        "winfsp-a64.dll"
    } else if cfg!(target_arch = "x86") {
        "winfsp-x86.dll"
    } else {
        "winfsp-x64.dll"
    };
    winreg::RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"SOFTWARE\WinFsp", KEY_READ | KEY_WOW64_32KEY)
        .and_then(|key| key.get_value::<String, _>("InstallDir"))
        .map(|dir| vec![Path::new(&dir).join("bin").join(dll)])
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn library_candidates() -> Vec<PathBuf> {
    ["/usr/local/lib/libfuse.2.dylib", "/usr/local/lib/libosxfuse.2.dylib"].map(PathBuf::from).into()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn library_candidates() -> Vec<PathBuf> {
    ["libfuse.so.2", "libfuse.so"].map(PathBuf::from).into()
}

fn load_fuse() -> Result<Library, String> {
    let candidates = match std::env::var_os("FUSE_LIBRARY_PATH") {
        Some(path) => vec![PathBuf::from(path)],
        None => library_candidates(),
    };
    let mut error = String::from("not installed");
    for path in candidates {
        // SAFETY: loading the system's FUSE library runs only its own initialisers.
        match unsafe { Library::new(&path) } {
            Ok(lib) => return Ok(lib),
            Err(e) => error = e.to_string(),
        }
    }
    let name = if cfg!(windows) { "WinFsp" } else { "libfuse 2" };
    Err(format!("Unable to load {name}: {error}"))
}

/// Unlocks a container and serves it at `mountpoint` until it is unmounted.
pub fn mount_blocking(filepath: &Path, mountpoint: &str, password: &str) -> Result<(), String> {
    let vault = Vault::open(filepath, password)?;
    let mountpoint = crate::platform::normalize_mountpoint(mountpoint)?;
    let fuse = load_fuse()?;
    VAULT.set(Mutex::new(vault)).map_err(|_| "A vault is already mounted by this process.")?;

    let options = if cfg!(windows) {
        "fsname=NoCrateFS,volname=NoCrate,uid=-1,gid=-1"
    } else {
        "fsname=NoCrateFS"
    };
    let args = ["fuse", "-f", "-s", "-o", options, mountpoint.as_str()]
        .into_iter()
        .map(CString::new)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "Mount point contains a NUL character.")?;
    let mut argv: Vec<*const c_char> = args.iter().map(|a| a.as_ptr()).collect();
    argv.push(std::ptr::null());

    type FuseMain = unsafe extern "C" fn(
        c_int,
        *const *const c_char,
        *const Operations,
        usize,
        *mut c_void,
    ) -> c_int;
    // SAFETY: the signature matches fuse_main_real, and argv, OPERATIONS and
    // the library itself all outlive the call.
    let status = unsafe {
        let fuse_main = fuse.get::<FuseMain>(b"fuse_main_real\0").map_err(|e| e.to_string())?;
        fuse_main(
            args.len() as c_int,
            argv.as_ptr(),
            &OPERATIONS,
            std::mem::size_of::<Operations>(),
            std::ptr::null_mut(),
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(format!("FUSE could not mount '{mountpoint}' (code {status})."))
    }
}
