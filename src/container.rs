//! The `.nocrate` file format and the in-memory filesystem stored inside it.
//!
//! Layout: 8-byte magic, 16-byte salt, u64 LE token length, Fernet token, and
//! (fixed mode only) random padding. Version 1 files have no length field.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::{STANDARD, URL_SAFE};
use base64::Engine;
use fernet::Fernet;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

const MAGIC_V1: &[u8; 8] = b"NOCRATE1";
const MAGIC: &[u8; 8] = b"NOCRATE2";
const SALT_LEN: usize = 16;
const HEADER_LEN: u64 = 8 + SALT_LEN as u64 + 8;
const KDF_ROUNDS: u32 = 480_000;
const MB: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Dynamic,
    Capped,
    Fixed,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Dynamic, Mode::Capped, Mode::Fixed];

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Dynamic => "dynamic",
            Mode::Capped => "capped",
            Mode::Fixed => "fixed",
        }
    }

    pub fn needs_size(self) -> bool {
        self != Mode::Dynamic
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Node {
    Dir {
        children: Vec<String>,
    },
    File {
        #[serde(with = "b64")]
        content: Vec<u8>,
    },
}

mod b64 {
    use super::*;
    use serde::{de::Error, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(data: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(data))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        STANDARD.decode(text).map_err(D::Error::custom)
    }
}

type Tree = IndexMap<String, Node>;

#[derive(Serialize)]
struct Payload<'a> {
    meta: &'a Map<String, Value>,
    fs: &'a Tree,
}

/// Usage summary, also sent by the daemon in status replies.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Stats {
    pub mode: String,
    pub max_bytes: u64,
    pub used_bytes: u64,
    pub file_count: u64,
    pub disk_size: u64,
}

/// Errors a filesystem operation can report back to FUSE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsError {
    NotFound,
    Exists,
    NotDir,
    IsDir,
    NotEmpty,
    Invalid,
    NoSpace,
    Io,
}

impl From<io::Error> for FsError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::StorageFull => FsError::NoSpace,
            _ => FsError::Io,
        }
    }
}

pub struct Attr {
    pub is_dir: bool,
    pub size: u64,
}

fn cipher(password: &str, salt: &[u8]) -> Fernet {
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password.as_bytes(), salt, KDF_ROUNDS, &mut key);
    Fernet::new(&URL_SAFE.encode(key)).expect("a 32-byte key is always valid")
}

fn random(buf: &mut [u8]) -> io::Result<()> {
    getrandom::fill(buf).map_err(|e| io::Error::other(e.to_string()))
}

fn write_header(f: &mut File, salt: &[u8], token: &[u8]) -> io::Result<()> {
    f.write_all(MAGIC)?;
    f.write_all(salt)?;
    f.write_all(&(token.len() as u64).to_le_bytes())?;
    f.write_all(token)
}

/// Replaces `path` in one step, so a crash leaves either the old or the new
/// contents but never a mix. Needs room on the disk for both copies.
fn replace_file(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    // Follow links, so that the vault is replaced and not the link to it.
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    // The name is fixed: a leftover from a crash is reused by the next save.
    let mut temp = target.clone().into_os_string();
    temp.push(".saving");
    let temp = PathBuf::from(temp);

    let mut f = File::create(&temp)?;
    let result = write(&mut f)
        .and_then(|()| f.set_permissions(fs::metadata(&target)?.permissions()))
        // Contents must reach the disk before the rename does.
        .and_then(|()| f.sync_all());
    drop(f);
    let result = result.and_then(|()| rename_over(&temp, &target));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    // Virus scanners and backup tools can hold a file open for a moment on Windows.
    for _ in 0..20 {
        match fs::rename(from, to) {
            Err(e) if cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            result => return result,
        }
    }
    fs::rename(from, to)
}

/// Creates a new container holding a single welcome file.
pub fn create(path: &Path, password: &str, mode: Mode, max_mb: u64) -> Result<(), String> {
    if path.exists() {
        return Err(format!("'{}' already exists.", path.display()));
    }
    if mode.needs_size() && max_mb == 0 {
        return Err("Capacity must be greater than 0 for capped/fixed modes.".into());
    }
    let max_bytes = max_mb.checked_mul(MB).ok_or("Capacity is too large.")?;

    let mut salt = [0u8; SALT_LEN];
    random(&mut salt).map_err(|e| e.to_string())?;

    let payload = json!({
        "meta": { "mode": mode.as_str(), "max_bytes": max_bytes },
        "fs": {
            "/": { "type": "dir", "children": ["welcome.txt"] },
            "/welcome.txt": {
                "type": "file",
                "content": STANDARD.encode("Welcome to your encrypted NoCrate!"),
            },
        },
    });
    let token = cipher(password, &salt).encrypt(payload.to_string().as_bytes());

    let used = HEADER_LEN + token.len() as u64;
    if mode == Mode::Fixed && used > max_bytes {
        return Err(format!("Fixed size ({max_mb} MB) is too small for container overhead."));
    }

    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    let write = |f: &mut File| -> io::Result<()> {
        write_header(f, &salt, token.as_bytes())?;
        if mode == Mode::Fixed {
            let mut chunk = vec![0u8; MB as usize];
            let mut remaining = max_bytes - used;
            while remaining > 0 {
                let step = remaining.min(MB) as usize;
                random(&mut chunk[..step])?;
                f.write_all(&chunk[..step])?;
                remaining -= step as u64;
            }
        }
        Ok(())
    };
    let result = write(&mut f);
    drop(f);
    result.map_err(|e| {
        // We created this file just now, so a half-written one is ours to remove.
        let _ = fs::remove_file(path);
        e.to_string()
    })
}

/// Splits "/a/b" into ("/a", "b").
fn split(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some(("", name)) => ("/", name),
        Some((parent, name)) => (parent, name),
        None => ("/", path),
    }
}

/// An unlocked container. Every change is written back to disk immediately.
pub struct Vault {
    path: PathBuf,
    salt: [u8; SALT_LEN],
    cipher: Fernet,
    meta: Map<String, Value>,
    tree: Tree,
}

impl Vault {
    pub fn open(path: &Path, password: &str) -> Result<Vault, String> {
        const BAD_FORMAT: &str = "Invalid .nocrate file format.";
        const BAD_DATA: &str = "Incorrect password or corrupted file!";

        let mut f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut magic = [0u8; 8];
        f.read_exact(&mut magic).map_err(|_| BAD_FORMAT)?;
        if &magic != MAGIC && &magic != MAGIC_V1 {
            return Err(BAD_FORMAT.into());
        }
        let mut salt = [0u8; SALT_LEN];
        f.read_exact(&mut salt).map_err(|_| BAD_FORMAT)?;

        let mut token = Vec::new();
        if &magic == MAGIC {
            let mut len = [0u8; 8];
            f.read_exact(&mut len).map_err(|_| BAD_FORMAT)?;
            f.take(u64::from_le_bytes(len)).read_to_end(&mut token)
        } else {
            f.read_to_end(&mut token)
        }
        .map_err(|e| e.to_string())?;

        let cipher = cipher(password, &salt);
        let token = String::from_utf8(token).map_err(|_| BAD_DATA)?;
        let plain = cipher.decrypt(&token).map_err(|_| BAD_DATA)?;
        let mut root: Map<String, Value> = serde_json::from_slice(&plain).map_err(|_| BAD_DATA)?;

        let (meta, tree) = if root.contains_key("meta") && root.contains_key("fs") {
            (root["meta"].take(), root["fs"].take())
        } else {
            (json!({ "mode": "dynamic", "max_bytes": 0 }), Value::Object(root))
        };
        let Value::Object(meta) = meta else {
            return Err(BAD_DATA.into());
        };
        let tree = serde_json::from_value(tree).map_err(|_| BAD_DATA)?;

        Ok(Vault { path: path.to_path_buf(), salt, cipher, meta, tree })
    }

    pub fn mode(&self) -> &str {
        self.meta.get("mode").and_then(Value::as_str).unwrap_or("dynamic")
    }

    pub fn max_bytes(&self) -> u64 {
        self.meta.get("max_bytes").and_then(Value::as_u64).unwrap_or(0)
    }

    pub fn used_bytes(&self) -> u64 {
        self.tree
            .values()
            .map(|n| match n {
                Node::File { content } => content.len() as u64,
                Node::Dir { .. } => 0,
            })
            .sum()
    }

    pub fn stats(&self) -> Result<Stats, String> {
        Ok(Stats {
            mode: self.mode().to_string(),
            max_bytes: self.max_bytes(),
            used_bytes: self.used_bytes(),
            file_count: self.tree.values().filter(|n| matches!(n, Node::File { .. })).count() as u64,
            disk_size: fs::metadata(&self.path).map_err(|e| e.to_string())?.len(),
        })
    }

    /// Folder on the host disk that holds the container.
    pub fn host_dir(&self) -> PathBuf {
        let abs = std::path::absolute(&self.path).unwrap_or_else(|_| self.path.clone());
        abs.parent().map(Path::to_path_buf).unwrap_or(abs)
    }

    fn save(&self) -> Result<(), FsError> {
        let payload = serde_json::to_vec(&Payload { meta: &self.meta, fs: &self.tree })
            .map_err(|_| FsError::Io)?;
        let token = self.cipher.encrypt(&payload);
        let max = self.max_bytes();

        if self.mode() == "fixed" && max > 0 {
            if HEADER_LEN + token.len() as u64 > max {
                return Err(FsError::NoSpace);
            }
            let mut f = OpenOptions::new().write(true).open(&self.path)?;
            f.seek(SeekFrom::Start(HEADER_LEN - 8))?;
            f.write_all(&(token.len() as u64).to_le_bytes())?;
            f.write_all(token.as_bytes())?;
        } else {
            replace_file(&self.path, |f| write_header(f, &self.salt, token.as_bytes()))?;
        }
        Ok(())
    }

    fn children_mut(&mut self, dir: &str) -> Result<&mut Vec<String>, FsError> {
        match self.tree.get_mut(dir) {
            Some(Node::Dir { children }) => Ok(children),
            Some(Node::File { .. }) => Err(FsError::NotDir),
            None => Err(FsError::NotFound),
        }
    }

    fn link(&mut self, path: &str) -> Result<(), FsError> {
        let (parent, name) = split(path);
        let children = self.children_mut(parent)?;
        if !children.iter().any(|c| c == name) {
            children.push(name.to_string());
        }
        Ok(())
    }

    fn unlink_name(&mut self, path: &str) {
        let (parent, name) = split(path);
        if let Ok(children) = self.children_mut(parent) {
            children.retain(|c| c != name);
        }
    }

    fn file(&self, path: &str) -> Result<&Vec<u8>, FsError> {
        match self.tree.get(path) {
            Some(Node::File { content }) => Ok(content),
            Some(Node::Dir { .. }) => Err(FsError::IsDir),
            None => Err(FsError::NotFound),
        }
    }

    /// Grows (zero-filled) a file to at least `len`, honouring the capacity limit.
    fn file_grown_to(&mut self, path: &str, len: usize) -> Result<&mut Vec<u8>, FsError> {
        let current = self.file(path)?.len();
        let added = len.saturating_sub(current);
        let max = self.max_bytes();
        if max > 0 && self.used_bytes().saturating_add(added as u64) > max {
            return Err(FsError::NoSpace);
        }
        let Some(Node::File { content }) = self.tree.get_mut(path) else {
            return Err(FsError::NotFound);
        };
        content.try_reserve(added).map_err(|_| FsError::NoSpace)?;
        if added > 0 {
            content.resize(len, 0);
        }
        Ok(content)
    }

    pub fn getattr(&self, path: &str) -> Result<Attr, FsError> {
        match self.tree.get(path) {
            Some(Node::Dir { .. }) => Ok(Attr { is_dir: true, size: 0 }),
            Some(Node::File { content }) => Ok(Attr { is_dir: false, size: content.len() as u64 }),
            None => Err(FsError::NotFound),
        }
    }

    pub fn readdir(&self, path: &str) -> Result<&[String], FsError> {
        match self.tree.get(path) {
            Some(Node::Dir { children }) => Ok(children),
            Some(Node::File { .. }) => Err(FsError::NotDir),
            None => Err(FsError::NotFound),
        }
    }

    pub fn read(&self, path: &str, offset: u64, size: usize) -> Result<&[u8], FsError> {
        let content = self.file(path)?;
        let start = (offset as usize).min(content.len());
        let end = start.saturating_add(size).min(content.len());
        Ok(&content[start..end])
    }

    pub fn write(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<(), FsError> {
        let start = usize::try_from(offset).map_err(|_| FsError::Invalid)?;
        let end = start.checked_add(data.len()).ok_or(FsError::Invalid)?;
        self.file_grown_to(path, end)?[start..end].copy_from_slice(data);
        self.save()
    }

    pub fn truncate(&mut self, path: &str, len: u64) -> Result<(), FsError> {
        let len = usize::try_from(len).map_err(|_| FsError::Invalid)?;
        if len > self.file(path)?.len() {
            self.file_grown_to(path, len)?;
        } else if let Some(Node::File { content }) = self.tree.get_mut(path) {
            content.truncate(len);
        }
        self.save()
    }

    pub fn create_file(&mut self, path: &str) -> Result<(), FsError> {
        if matches!(self.tree.get(path), Some(Node::Dir { .. })) {
            return Err(FsError::IsDir);
        }
        self.link(path)?;
        self.tree.insert(path.to_string(), Node::File { content: Vec::new() });
        self.save()
    }

    pub fn mkdir(&mut self, path: &str) -> Result<(), FsError> {
        if self.tree.contains_key(path) {
            return Err(FsError::Exists);
        }
        self.link(path)?;
        self.tree.insert(path.to_string(), Node::Dir { children: Vec::new() });
        self.save()
    }

    pub fn unlink(&mut self, path: &str) -> Result<(), FsError> {
        self.file(path)?;
        self.tree.shift_remove(path);
        self.unlink_name(path);
        self.save()
    }

    pub fn rmdir(&mut self, path: &str) -> Result<(), FsError> {
        if path == "/" {
            return Err(FsError::Invalid);
        }
        if !self.readdir(path)?.is_empty() {
            return Err(FsError::NotEmpty);
        }
        self.tree.shift_remove(path);
        self.unlink_name(path);
        self.save()
    }

    pub fn rename(&mut self, old: &str, new: &str) -> Result<(), FsError> {
        if !self.tree.contains_key(old) {
            return Err(FsError::NotFound);
        }
        if old == new {
            return Ok(());
        }
        let old_prefix = format!("{old}/");
        if old == "/" || new.starts_with(&old_prefix) {
            return Err(FsError::Invalid);
        }
        if matches!(self.tree.get(new), Some(Node::Dir { children }) if !children.is_empty()) {
            return Err(FsError::NotEmpty);
        }

        self.link(new)?;
        self.unlink_name(old);
        // Entries are keyed by full path, so a folder's contents have to move with it.
        let moved: Vec<String> = self
            .tree
            .keys()
            .filter(|k| *k == old || k.starts_with(&old_prefix))
            .cloned()
            .collect();
        for key in moved {
            if let Some(node) = self.tree.shift_remove(&key) {
                self.tree.insert(format!("{new}{}", &key[old.len()..]), node);
            }
        }
        self.save()
    }
}
