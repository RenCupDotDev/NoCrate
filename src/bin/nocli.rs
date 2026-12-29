//! Command-line client.

use std::path::Path;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use nocrate::container::{self, Vault};
use nocrate::{platform, rpc};

#[derive(Parser)]
#[command(name = "nocli", about = "NoCrate CLI - Encrypted Container Manager")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create a new .nocrate container
    Create {
        /// Path for the new .nocrate file
        file: String,
        #[arg(long, value_enum, default_value = "dynamic")]
        mode: Mode,
        /// Capacity in MB (for capped/fixed)
        #[arg(long, default_value_t = 0)]
        size: u64,
    },
    /// Login, decrypt, and mount via NoDaemon
    Mount {
        /// Path to the .nocrate file
        file: String,
        #[arg(default_value = platform::DEFAULT_MOUNT)]
        mountpoint: String,
    },
    /// Lock and unmount active container(s)
    Unmount {
        /// Drive/folder to unmount (blank = all)
        #[arg(default_value = "", hide_default_value = true)]
        mountpoint: String,
    },
    /// Show active mounts managed by NoDaemon
    Status,
    /// Unmount all containers and stop NoDaemon
    StopDaemon,
    /// Inspect storage mode and usage of a .nocrate file
    Info {
        /// Path to the .nocrate file
        file: String,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Mode {
    Dynamic,
    Capped,
    Fixed,
}

impl From<Mode> for container::Mode {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Dynamic => Self::Dynamic,
            Mode::Capped => Self::Capped,
            Mode::Fixed => Self::Fixed,
        }
    }
}

fn ask(prompt: &str) -> Result<String, String> {
    rpassword::prompt_password(prompt).map_err(|e| format!("Error: could not read password: {e}"))
}

fn create(file: &str, mode: container::Mode, size: u64) -> Result<(), String> {
    if mode.needs_size() && size == 0 {
        return Err("Error: --size <MB> must be greater than 0 for capped or fixed mode.".into());
    }
    let password = ask("Set password: ")?;
    if password != ask("Confirm password: ")? {
        return Err("Error: Passwords do not match.".into());
    }
    container::create(Path::new(file), &password, mode, size).map_err(|e| format!("Error: {e}"))?;
    println!("Created '{file}' (mode={}, size={size} MB).", mode.as_str());
    Ok(())
}

fn status() -> Result<(), String> {
    let status = rpc::status().map_err(|e| format!("Error: {e}"))?;
    println!("NoDaemon running (PID {})", status.pid);
    if status.mounts.is_empty() {
        println!("Active mounts: None");
    }
    for (mountpoint, info) in &status.mounts {
        println!("  - {mountpoint} -> {} [{}]", info.filepath, info.stats.mode);
    }
    Ok(())
}

fn info(file: &str) -> Result<(), String> {
    let password = ask("Enter password: ")?;
    let stats = Vault::open(Path::new(file), &password)
        .and_then(|v| v.stats())
        .map_err(|e| format!("Error: {e}"))?;
    let capacity = match stats.max_bytes {
        0 => "Unlimited".to_string(),
        n => format!("{} MB", n / (1024 * 1024)),
    };
    let kb = |bytes: u64| bytes as f64 / 1024.0;
    println!("File:       {file}");
    println!("Mode:       {}", stats.mode);
    println!("Capacity:   {capacity}");
    println!("Used Data:  {:.1} KB ({} files)", kb(stats.used_bytes), stats.file_count);
    println!("Disk Size:  {:.1} KB", kb(stats.disk_size));
    Ok(())
}

fn run(command: Cmd) -> Result<(), String> {
    match command {
        Cmd::Create { file, mode, size } => create(&file, mode.into(), size),
        Cmd::Mount { file, mountpoint } => {
            let password = ask("Enter password: ")?;
            let mounted = rpc::mount(&file, &mountpoint, &password)
                .map_err(|e| format!("Mount failed: {e}"))?;
            println!("Mounted '{}' at {} via NoDaemon.", mounted.filepath, mounted.mountpoint);
            println!("The drive stays mounted in the background until you run 'nocli unmount'.");
            Ok(())
        }
        Cmd::Unmount { mountpoint } => {
            let unmounted =
                rpc::unmount(&mountpoint).map_err(|e| format!("Unmount failed: {e}"))?;
            if unmounted.is_empty() {
                println!("No active mounts found.");
            } else {
                println!("Locked and unmounted: {}", unmounted.join(", "));
            }
            Ok(())
        }
        Cmd::Status => status(),
        Cmd::StopDaemon => {
            println!("{}", rpc::stop().map_err(|e| format!("Error: {e}"))?);
            Ok(())
        }
        Cmd::Info { file } => info(&file),
    }
}

fn main() -> ExitCode {
    match run(Cli::parse().command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            println!("{message}");
            ExitCode::FAILURE
        }
    }
}
