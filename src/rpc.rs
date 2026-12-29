//! Client side of the NoDaemon protocol: one JSON object per line over TCP.

use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::container::Stats;
use crate::platform::{normalize_mountpoint, spawn_daemon};

pub const DAEMON_ADDR: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 47892);

#[derive(Deserialize)]
pub struct MountInfo {
    pub filepath: String,
    pub stats: Stats,
}

#[derive(Deserialize)]
pub struct Status {
    pub pid: u32,
    pub mounts: IndexMap<String, MountInfo>,
}

#[derive(Deserialize)]
pub struct Mounted {
    pub filepath: String,
    pub mountpoint: String,
}

fn connect() -> io::Result<TcpStream> {
    TcpStream::connect_timeout(&DAEMON_ADDR, Duration::from_millis(500))
}

fn exchange(mut stream: TcpStream, request: &Value) -> Result<Value, String> {
    let run = |stream: &mut TcpStream| -> io::Result<Value> {
        // Unlocking a large vault takes a while, so be patient once connected.
        stream.set_read_timeout(Some(Duration::from_secs(120)))?;
        stream.write_all(format!("{request}\n").as_bytes())?;
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line)?;
        Ok(serde_json::from_str(&line)?)
    };
    let reply = run(&mut stream).map_err(|e| format!("No valid reply from NoDaemon: {e}"))?;
    if reply["ok"] == true {
        Ok(reply)
    } else {
        Err(reply["error"].as_str().unwrap_or("Request failed").to_string())
    }
}

/// Sends a command, starting NoDaemon first if it is not running.
fn request(payload: Value) -> Result<Value, String> {
    if let Ok(stream) = connect() {
        return exchange(stream, &payload);
    }
    spawn_daemon()?;
    for _ in 0..25 {
        std::thread::sleep(Duration::from_millis(150));
        if let Ok(stream) = connect() {
            return exchange(stream, &payload);
        }
    }
    Err("Failed to start NoDaemon background service.".into())
}

fn parse<T: serde::de::DeserializeOwned>(reply: Value) -> Result<T, String> {
    serde_json::from_value(reply).map_err(|e| format!("Unexpected reply from NoDaemon: {e}"))
}

pub fn mount(filepath: &str, mountpoint: &str, password: &str) -> Result<Mounted, String> {
    let filepath = std::path::absolute(Path::new(filepath)).map_err(|e| e.to_string())?;
    parse(request(json!({
        "cmd": "mount",
        "filepath": filepath.to_string_lossy(),
        "mountpoint": normalize_mountpoint(mountpoint)?,
        "password": password,
    }))?)
}

/// Unmounts one mount point, or all of them if it is blank.
pub fn unmount(mountpoint: &str) -> Result<Vec<String>, String> {
    let mut reply = request(json!({
        "cmd": "unmount",
        "mountpoint": normalize_mountpoint(mountpoint)?,
    }))?;
    parse(reply["unmounted"].take())
}

pub fn status() -> Result<Status, String> {
    parse(request(json!({ "cmd": "status" }))?)
}

/// Stops NoDaemon without starting it first.
pub fn stop() -> Result<String, String> {
    match connect() {
        Ok(stream) => {
            let reply = exchange(stream, &json!({ "cmd": "shutdown" }))?;
            Ok(reply["message"].as_str().unwrap_or("NoDaemon stopped.").to_string())
        }
        Err(_) => Ok("NoDaemon already stopped.".into()),
    }
}
