//! Background service that owns the active mounts for the CLI, TUI and GUI.
//!
//! Each mount runs in its own worker process: this same program started with
//! `--worker <file> <mountpoint>` and the password in NOCRATE_PWD.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use nocrate::container::{Stats, Vault};
use nocrate::mount::mount_blocking;
use nocrate::platform::normalize_mountpoint;
use nocrate::rpc::DAEMON_ADDR;
use serde_json::{json, Map, Value};

const PASSWORD_VAR: &str = "NOCRATE_PWD";

struct Mount {
    filepath: String,
    worker: Child,
    stats: Stats,
}

#[derive(Default)]
struct Daemon {
    mounts: IndexMap<String, Mount>,
    stopping: bool,
}

/// Starts a worker and gives it a moment to fail (bad drive letter, no WinFsp...).
fn spawn_worker(filepath: &str, mountpoint: &str, password: &str) -> Result<Mount, String> {
    let stats = Vault::open(Path::new(filepath), password)?.stats()?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    cmd.args(["--worker", filepath, mountpoint])
        .env(PASSWORD_VAR, password)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut worker = cmd.spawn().map_err(|e| e.to_string())?;

    let deadline = Instant::now() + Duration::from_millis(800);
    while Instant::now() < deadline {
        if worker.try_wait().map_err(|e| e.to_string())?.is_some() {
            let mut message = Vec::new();
            if let Some(mut stderr) = worker.stderr.take() {
                let _ = stderr.read_to_end(&mut message);
            }
            let message = String::from_utf8_lossy(&message).trim().to_string();
            return Err(if message.is_empty() { "Unknown mount error".into() } else { message });
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    Ok(Mount { filepath: filepath.to_string(), worker, stats })
}

fn stop_worker(mountpoint: &str, mount: &mut Mount) -> Result<(), String> {
    if cfg!(unix) {
        let mut cmd = if cfg!(target_os = "macos") {
            Command::new("umount")
        } else {
            let mut c = Command::new("fusermount");
            c.arg("-u");
            c
        };
        let status = cmd.arg(mountpoint).status().map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("the folder is still in use, or the unmount command failed".into());
        }
        // The worker exits by itself once unmounted; let it finish cleanly.
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && matches!(mount.worker.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    if mount.worker.try_wait().map_err(|e| e.to_string())?.is_none() {
        mount.worker.kill().map_err(|e| e.to_string())?;
        mount.worker.wait().map_err(|e| e.to_string())?;
    }
    Ok(())
}

impl Daemon {
    fn handle(&mut self, req: &Value) -> Result<Value, String> {
        self.mounts.retain(|_, m| matches!(m.worker.try_wait(), Ok(None)));
        let field = |name: &str| req[name].as_str().unwrap_or_default();

        match field("cmd") {
            "ping" => Ok(json!({ "ok": true, "pid": std::process::id() })),
            "status" => {
                let mounts: Map<String, Value> = self
                    .mounts
                    .iter()
                    .map(|(mp, m)| (mp.clone(), json!({ "filepath": m.filepath, "stats": m.stats })))
                    .collect();
                Ok(json!({ "ok": true, "pid": std::process::id(), "mounts": mounts }))
            }
            "mount" => self.mount(field("filepath"), field("mountpoint"), field("password")),
            "unmount" => self.unmount(field("mountpoint")),
            "shutdown" => {
                // If a vault cannot be unmounted, stay alive and keep managing it.
                self.unmount("")?;
                self.stopping = true;
                Ok(json!({ "ok": true, "message": "NoDaemon unmounted all vaults and stopped." }))
            }
            other => Err(format!("Unknown command: {other}")),
        }
    }

    fn mount(&mut self, filepath: &str, mountpoint: &str, password: &str) -> Result<Value, String> {
        let mountpoint = normalize_mountpoint(mountpoint)?;
        if filepath.is_empty() || mountpoint.is_empty() || password.is_empty() {
            return Err("Missing filepath, mountpoint, or password.".into());
        }
        if !Path::new(filepath).exists() {
            return Err(format!("File '{filepath}' not found."));
        }
        if self.mounts.contains_key(&mountpoint) {
            return Err(format!("'{mountpoint}' is already mounted."));
        }
        let mount = spawn_worker(filepath, &mountpoint, password)?;
        let reply = json!({
            "ok": true,
            "mountpoint": mountpoint,
            "filepath": filepath,
            "stats": mount.stats,
        });
        self.mounts.insert(mountpoint, mount);
        Ok(reply)
    }

    fn unmount(&mut self, target: &str) -> Result<Value, String> {
        if self.mounts.is_empty() {
            return Ok(json!({ "ok": true, "unmounted": [] }));
        }
        let targets = if target.is_empty() {
            self.mounts.keys().cloned().collect()
        } else {
            vec![normalize_mountpoint(target)?]
        };
        for mp in &targets {
            let mount = self.mounts.get_mut(mp).ok_or(format!("'{mp}' is not mounted."))?;
            stop_worker(mp, mount).map_err(|e| format!("Failed to unmount '{mp}': {e}"))?;
            self.mounts.shift_remove(mp);
        }
        Ok(json!({ "ok": true, "unmounted": targets }))
    }

    fn serve_client(&mut self, mut stream: TcpStream) -> std::io::Result<()> {
        // Clients are served one at a time, so a silent one must not block the rest.
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut line = String::new();
        BufReader::new(&stream).read_line(&mut line)?;
        if line.is_empty() {
            return Ok(());
        }
        let reply = serde_json::from_str(&line)
            .map_err(|e| e.to_string())
            .and_then(|req| self.handle(&req))
            .unwrap_or_else(|error| json!({ "ok": false, "error": error }));
        stream.write_all(format!("{reply}\n").as_bytes())
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if let [_, flag, filepath, mountpoint] = args.as_slice() {
        if flag == "--worker" {
            let password = std::env::var(PASSWORD_VAR).unwrap_or_default();
            return match mount_blocking(Path::new(filepath), mountpoint, &password) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            };
        }
    }

    // If the port is taken, another NoDaemon is already running.
    let Ok(listener) = TcpListener::bind(DAEMON_ADDR) else {
        return ExitCode::SUCCESS;
    };
    let mut daemon = Daemon::default();
    while !daemon.stopping {
        if let Ok((stream, _)) = listener.accept() {
            let _ = daemon.serve_client(stream);
        }
    }
    ExitCode::SUCCESS
}
