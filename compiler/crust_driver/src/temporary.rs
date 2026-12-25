//! Temporary files that go away again, even if the program is stopped.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// The error of [`lock`] if somebody else has the file.
pub const SHARING_VIOLATION: i32 = 32;

/// Makes a file that nobody else can open while it is open here. Windows deletes it when it is closed, also when this
/// program is stopped.
pub fn lock(path: &Path) -> io::Result<File> {
    const DELETE_ON_CLOSE: u32 = 0x0400_0000;
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false).share_mode(0).custom_flags(DELETE_ON_CLOSE);
    options.open(path)
}

/// A folder for the files of one build. It is removed again when this value goes away. If the build is stopped before
/// that, the next one does it.
pub struct TemporaryFolder {
    pub path: PathBuf,
    /// `NAME.lock` beside the folder, which says that it is in use.
    _lock: File,
}

impl TemporaryFolder {
    pub fn new() -> io::Result<Self> {
        let all = std::env::temp_dir().join("crust-builds");
        fs::create_dir_all(&all)?;
        remove_old(&all);
        let mut number = 0;
        loop {
            let path = all.join(format!("{}-{number}", std::process::id()));
            let lock = lock(&lock_of(&path))?;
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path, _lock: lock }),
                // It couldn't be removed.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => number += 1,
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for TemporaryFolder {
    fn drop(&mut self) {
        // If this fails, the next build tries it again.
        _ = fs::remove_dir_all(&self.path);
    }
}

fn lock_of(folder: &Path) -> PathBuf {
    folder.with_extension("lock")
}

/// Removes the folders of builds that were stopped.
fn remove_old(all: &Path) {
    let Ok(entries) = fs::read_dir(all) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let is_number = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
        // Nothing else is removed, whoever has put it there.
        let is_ours = name
            .to_str()
            .and_then(|name| name.split_once('-'))
            .is_some_and(|(a, b)| is_number(a) && is_number(b));
        if is_ours && let Ok(_lock) = lock(&lock_of(&entry.path())) {
            _ = fs::remove_dir_all(entry.path());
        }
    }
}
