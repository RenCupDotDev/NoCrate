use std::path::PathBuf;

use nocrate::container::{create, FsError, Mode, Vault};

/// A container path in the temp folder that is removed when the test ends.
struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Self {
        let file = format!("nocrate-test-{}-{name}.nocrate", std::process::id());
        let path = std::env::temp_dir().join(file);
        let _ = std::fs::remove_file(&path);
        Temp(path)
    }

    fn vault(&self, mode: Mode, mb: u64) -> Vault {
        create(&self.0, "pw", mode, mb).unwrap();
        self.reopen()
    }

    fn reopen(&self) -> Vault {
        Vault::open(&self.0, "pw").unwrap()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn changes_survive_reopening() {
    let t = Temp::new("roundtrip");
    let mut v = t.vault(Mode::Dynamic, 0);
    v.create_file("/ü.bin").unwrap();
    v.write("/ü.bin", 3, b"abc").unwrap();
    v.truncate("/welcome.txt", 7).unwrap();

    let v = t.reopen();
    assert_eq!(v.readdir("/").unwrap(), ["welcome.txt", "ü.bin"]);
    assert_eq!(v.read("/ü.bin", 0, 100).unwrap(), b"\0\0\0abc");
    assert_eq!(v.read("/ü.bin", 99, 100).unwrap(), b"");
    assert_eq!(v.read("/welcome.txt", 0, 100).unwrap(), b"Welcome");
}

#[test]
fn wrong_password_and_foreign_files_are_rejected() {
    let t = Temp::new("password");
    t.vault(Mode::Dynamic, 0);
    let error = Vault::open(&t.0, "nope").err().unwrap();
    assert_eq!(error, "Incorrect password or corrupted file!");

    std::fs::write(&t.0, b"something else entirely").unwrap();
    assert_eq!(Vault::open(&t.0, "pw").err().unwrap(), "Invalid .nocrate file format.");
}

#[test]
fn create_never_overwrites() {
    let t = Temp::new("overwrite");
    t.vault(Mode::Dynamic, 0);
    assert!(create(&t.0, "other", Mode::Dynamic, 0).unwrap_err().contains("already exists"));
    t.reopen();
}

#[test]
fn capped_vault_enforces_its_limit() {
    let t = Temp::new("capped");
    let mut v = t.vault(Mode::Capped, 1);
    v.create_file("/big").unwrap();
    assert_eq!(v.write("/big", 0, &vec![1; 1024 * 1024]), Err(FsError::NoSpace));
    assert_eq!(v.truncate("/big", u64::MAX), Err(FsError::NoSpace));
    v.write("/big", 0, &vec![1; 1024 * 1000]).unwrap();
}

#[test]
fn fixed_vault_keeps_its_size() {
    let t = Temp::new("fixed");
    let mut v = t.vault(Mode::Fixed, 1);
    v.create_file("/a").unwrap();
    v.write("/a", 0, &[7; 100_000]).unwrap();
    assert_eq!(std::fs::metadata(&t.0).unwrap().len(), 1024 * 1024);
    // Encoding overhead fills the container before the raw data reaches 1 MB.
    assert_eq!(v.write("/a", 0, &[7; 900_000]), Err(FsError::NoSpace));
    assert_eq!(t.reopen().read("/a", 0, 200_000).unwrap(), [7; 100_000]);
}

#[test]
fn renaming_a_folder_moves_its_contents() {
    let t = Temp::new("rename");
    let mut v = t.vault(Mode::Dynamic, 0);
    v.mkdir("/a").unwrap();
    v.mkdir("/a/sub").unwrap();
    v.create_file("/a/sub/f").unwrap();
    v.create_file("/ab").unwrap();
    assert_eq!(v.rename("/a", "/a/sub/x"), Err(FsError::Invalid));
    v.rename("/a", "/b").unwrap();

    let mut v = t.reopen();
    assert!(v.getattr("/b/sub/f").is_ok());
    assert!(v.getattr("/ab").is_ok());
    assert!(v.getattr("/a").is_err() && v.getattr("/a/sub/f").is_err());
    assert_eq!(v.rmdir("/b"), Err(FsError::NotEmpty));
    v.unlink("/b/sub/f").unwrap();
    v.rmdir("/b/sub").unwrap();
    v.rmdir("/b").unwrap();
    assert_eq!(v.readdir("/").unwrap(), ["welcome.txt", "ab"]);
}

fn saving_path(t: &Temp) -> PathBuf {
    let mut name = t.0.clone().into_os_string();
    name.push(".saving");
    name.into()
}

#[test]
fn failed_save_keeps_the_old_vault() {
    let t = Temp::new("failed-save");
    let mut v = t.vault(Mode::Dynamic, 0);
    v.create_file("/a").unwrap();
    assert!(!saving_path(&t).exists());

    // A folder in the way makes the temporary file impossible to create.
    std::fs::create_dir(saving_path(&t)).unwrap();
    assert_eq!(v.write("/a", 0, b"lost"), Err(FsError::Io));
    std::fs::remove_dir(saving_path(&t)).unwrap();
    assert_eq!(t.reopen().getattr("/a").unwrap().size, 0);

    v.write("/a", 0, b"kept").unwrap();
    assert_eq!(t.reopen().read("/a", 0, 9).unwrap(), b"kept");
}

/// Whatever a reader sees mid-save is what a crash at that moment would leave behind.
#[test]
fn vault_file_is_complete_at_every_moment_of_a_save() {
    let t = Temp::new("atomic");
    let mut v = t.vault(Mode::Dynamic, 0);
    v.create_file("/a").unwrap();

    let done = std::sync::atomic::AtomicBool::new(false);
    let (seen, broken) = std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let (mut seen, mut broken) = (0, 0);
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                // Windows can briefly refuse to open a file that is being replaced.
                let Ok(data) = std::fs::read(&t.0) else { continue };
                let token_len = data.get(24..32).map(|b| u64::from_le_bytes(b.try_into().unwrap()));
                seen += 1;
                broken += (token_len != Some((data.len() as u64).saturating_sub(32))) as u32;
            }
            (seen, broken)
        });
        let results: Vec<_> =
            (0..100u8).map(|i| v.write("/a", 0, &vec![i; 1_000_000])).collect();
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(results.iter().all(Result::is_ok), "a save failed: {results:?}");
        reader.join().unwrap()
    });
    assert!(seen > 20, "only {seen} reads happened during the saves");
    assert_eq!(broken, 0, "{broken} of {seen} reads found an incomplete vault");
    assert_eq!(t.reopen().read("/a", 0, 1).unwrap(), [99]);
}
