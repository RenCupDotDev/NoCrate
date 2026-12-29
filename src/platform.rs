//! Small operating-system helpers.

use std::path::Path;
use std::process::{Command, Stdio};

pub const DEFAULT_MOUNT: &str = if cfg!(windows) { "Z:" } else { "./unlocked_vault" };

/// Drive letters lose trailing slashes; folders become absolute and are created.
pub fn normalize_mountpoint(mountpoint: &str) -> Result<String, String> {
    let trimmed = mountpoint.trim();
    if cfg!(windows) || trimmed.is_empty() {
        return Ok(trimmed.trim_end_matches(['\\', '/']).to_string());
    }
    let abs = std::path::absolute(trimmed).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&abs).map_err(|e| e.to_string())?;
    Ok(abs.to_string_lossy().into_owned())
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetStdHandle(which: u32) -> *mut c_void;
        pub fn SetHandleInformation(handle: *mut c_void, mask: u32, flags: u32) -> i32;
        pub fn GetDiskFreeSpaceExW(
            dir: *const u16,
            available: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
}

/// Free bytes on the disk that holds `dir`.
#[cfg(windows)]
pub fn disk_free(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: `wide` is NUL-terminated and the optional outputs may be null.
    let ok = unsafe {
        win::GetDiskFreeSpaceExW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut free,
        )
    };
    (ok != 0).then_some(free)
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast)]
pub fn disk_free(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs is plain data, and `path` is NUL-terminated.
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(path.as_ptr(), &mut st) == 0)
            .then(|| st.f_bavail as u64 * st.f_frsize as u64)
    }
}

/// Starts NoDaemon (from the same folder as this program) detached from it.
pub fn spawn_daemon() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let daemon = exe.with_file_name(format!("nodaemon{}", std::env::consts::EXE_SUFFIX));
    let mut cmd = Command::new(&daemon);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const HANDLE_FLAG_INHERIT: u32 = 1;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
        // Otherwise the daemon would hold our output pipe open, and anything
        // capturing `nocli` output would wait forever.
        for which in [-10i32, -11, -12] {
            // SAFETY: only clears the inherit flag; bad handles are rejected.
            unsafe {
                win::SetHandleInformation(win::GetStdHandle(which as u32), HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // A session of its own, so closing the terminal does not stop the daemon.
        // SAFETY: setsid is async-signal-safe and touches no memory of ours.
        unsafe {
            cmd.pre_exec(|| match libc::setsid() {
                -1 => Err(std::io::Error::last_os_error()),
                _ => Ok(()),
            });
        }
    }

    cmd.spawn()
        .map(drop)
        .map_err(|e| format!("Could not start '{}': {e}", daemon.display()))
}

/// Opens a freshly mounted drive in Explorer (Windows only).
pub fn open_drive(mountpoint: &str) {
    if cfg!(windows) {
        let _ = Command::new("explorer.exe").arg(format!("{mountpoint}\\")).spawn();
    }
}
