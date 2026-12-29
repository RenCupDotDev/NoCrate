//! State and actions behind the vault form that the TUI and GUI both show.
//!
//! Slow work runs on a background thread; call `poll` regularly for results.

use std::path::Path;
use std::sync::mpsc::{channel, Receiver, Sender};

use crate::container::{self, Mode};
use crate::{platform, rpc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Busy,
    Ok,
    Error,
}

type Outcome = Result<Event, String>;

enum Event {
    Synced(rpc::Status),
    Created(String),
    Mounted(rpc::Status),
    Unmounted(rpc::Status),
}

pub struct Form {
    pub file: String,
    pub mountpoint: String,
    pub mode: Mode,
    pub size: String,
    pub password: String,
    pub status: String,
    pub level: Level,
    mounted: bool,
    busy: bool,
    tx: Sender<Outcome>,
    rx: Receiver<Outcome>,
}

impl Form {
    /// Creates the form and starts connecting to NoDaemon.
    pub fn new() -> Self {
        let (tx, rx) = channel();
        let mut form = Form {
            file: "vault.nocrate".into(),
            mountpoint: platform::DEFAULT_MOUNT.into(),
            mode: Mode::Dynamic,
            size: "100".into(),
            password: String::new(),
            status: String::new(),
            level: Level::Info,
            mounted: false,
            busy: false,
            tx,
            rx,
        };
        form.start("Connecting to NoDaemon...", || {
            rpc::status().map(Event::Synced).map_err(|e| format!("Daemon Error: {e}"))
        });
        form
    }

    pub fn busy(&self) -> bool {
        self.busy
    }

    /// Whether "Create New" and "Login & Mount" are available.
    pub fn can_open(&self) -> bool {
        !self.busy && !self.mounted
    }

    pub fn can_unmount(&self) -> bool {
        !self.busy && self.mounted
    }

    fn set_status(&mut self, level: Level, message: impl Into<String>) {
        self.level = level;
        self.status = message.into();
    }

    fn start(&mut self, message: &str, job: impl FnOnce() -> Outcome + Send + 'static) {
        self.busy = true;
        self.set_status(Level::Busy, message);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(job());
        });
    }

    /// Applies finished background work.
    pub fn poll(&mut self) {
        while let Ok(outcome) = self.rx.try_recv() {
            self.busy = false;
            match outcome {
                Ok(Event::Synced(status)) => self.apply(status),
                Ok(Event::Created(message)) => self.set_status(Level::Ok, message),
                Ok(Event::Mounted(status)) => {
                    self.password.clear();
                    self.apply(status);
                }
                Ok(Event::Unmounted(status)) => {
                    self.apply(status);
                    self.set_status(Level::Ok, "Vault locked and unmounted via NoDaemon.");
                }
                Err(message) => self.set_status(Level::Error, message),
            }
        }
    }

    fn apply(&mut self, status: rpc::Status) {
        self.mounted = !status.mounts.is_empty();
        if let Some((mountpoint, info)) = status.mounts.into_iter().next() {
            self.set_status(Level::Ok, format!("NoDaemon Active — Mounted at {mountpoint}"));
            self.mountpoint = mountpoint;
            self.file = info.filepath;
        } else {
            self.set_status(Level::Info, format!("NoDaemon Ready (PID {}) / Locked", status.pid));
        }
    }

    pub fn create(&mut self) {
        if !self.can_open() {
            return;
        }
        let file = self.file.trim().to_string();
        let password = self.password.clone();
        let mode = self.mode;
        if file.is_empty() || password.is_empty() {
            return self.set_status(Level::Error, "Enter both a file path and password.");
        }
        let size = match self.size.trim().parse::<u64>() {
            _ if !mode.needs_size() => 0,
            Ok(size) if size > 0 => size,
            _ => return self.set_status(Level::Error, "Enter a valid positive capacity in MB."),
        };
        self.start("Creating encrypted container...", move || {
            container::create(Path::new(&file), &password, mode, size)?;
            let name = Path::new(&file).file_name().unwrap_or_default().to_string_lossy();
            let label = match size {
                0 => "Dynamic".to_string(),
                _ => format!("{size} MB ({})", mode.as_str()),
            };
            Ok(Event::Created(format!("Created '{name}' [{label}]!")))
        });
    }

    pub fn mount(&mut self) {
        if !self.can_open() {
            return;
        }
        let file = self.file.trim().to_string();
        let mountpoint = self.mountpoint.trim().to_string();
        let password = self.password.clone();
        if file.is_empty() || mountpoint.is_empty() || password.is_empty() {
            return self
                .set_status(Level::Error, "Fill in file path, mount point, and password.");
        }
        self.start("Unlocking and mounting...", move || {
            let mounted = rpc::mount(&file, &mountpoint, &password)
                .map_err(|e| format!("Mount failed: {e}"))?;
            platform::open_drive(&mounted.mountpoint);
            rpc::status().map(Event::Mounted).map_err(|e| format!("Daemon Error: {e}"))
        });
    }

    pub fn unmount(&mut self) {
        if !self.can_unmount() {
            return;
        }
        let mountpoint = self.mountpoint.trim().to_string();
        self.start("Locking and unmounting...", move || {
            rpc::unmount(&mountpoint).map_err(|e| format!("Unmount failed: {e}"))?;
            rpc::status().map(Event::Unmounted).map_err(|e| format!("Daemon Error: {e}"))
        });
    }
}

impl Default for Form {
    fn default() -> Self {
        Self::new()
    }
}
