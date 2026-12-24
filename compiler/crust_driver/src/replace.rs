//! Puts a finished program and its `.pdb` in their places.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crust_source::display_path;

/// Replaces an old program and its `.pdb` by new ones. If that fails, the old ones stay, and still belong to each other.
/// Somebody who starts the program meanwhile gets a whole one.
///
/// Until the end, there are more files beside them: `NAME.exe.crust-new`, `NAME.pdb.crust-new`, and the old
/// `NAME.pdb.crust-old`. A build that is stopped in between leaves them there, and the next one undoes what it did.
pub fn replace(new: &Path, output: &Path) -> Result<(), String> {
    let [info, made_info] = [output, new].map(|program| program.with_extension("pdb"));
    let _lock = lock(&beside(&info, "lock")).map_err(failed(output, ", another build may be writing it"))?;
    let [new_output, new_info, old_info] =
        [(output, "new"), (&info, "new"), (&info, "old")].map(|(path, state)| beside(path, state));
    // The program is the last to get its place. So here, a build was stopped before that.
    if new_output.exists() && old_info.exists() {
        fs::rename(&old_info, &info).map_err(failed(&info, IN_USE))?;
    }
    let swap = || {
        // Moving a file from another folder isn't enough. It would keep the rights of that folder, and it can't leave
        // its drive.
        fs::copy(new, &new_output).map_err(failed(output, ""))?;
        fs::copy(&made_info, &new_info).map_err(failed(&info, ""))?;
        let had_info = match fs::rename(&info, &old_info) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(failed(&info, IN_USE)(error));
            }
            result => result.is_ok(),
        };
        fs::rename(&new_info, &info)
            .map_err(failed(&info, IN_USE))
            .and_then(|()| {
                fs::rename(&new_output, output).map_err(failed(output, ", it may still be running"))
            })
            .inspect_err(|_| {
                _ = if had_info { fs::rename(&old_info, &info) } else { fs::remove_file(&info) };
            })
    };
    let result = swap();
    if result.is_err() && old_info.exists() {
        // Somebody has just opened the new `.pdb`. The next build tries again.
        let (info, old_info) = (display_path(&info), display_path(&old_info));
        return result
            .map_err(|problem| format!("{problem}\n`{info}` doesn't fit it now, but `{old_info}` does"));
    }
    for file in [old_info, new_info, new_output] {
        _ = fs::remove_file(file);
    }
    result
}

const IN_USE: &str = ", a debugger may still be using it";

fn failed(path: &Path, reason: &'static str) -> impl Fn(io::Error) -> String {
    let path = display_path(path);
    move |error| format!("can't replace `{path}`{reason}: {error}")
}

/// The path of a file that is only there while others are replaced.
fn beside(path: &Path, state: &str) -> PathBuf {
    let mut beside = path.as_os_str().to_owned();
    beside.push(format!(".crust-{state}"));
    beside.into()
}

/// Waits until no other build is replacing the same files. The lock lasts as long as the file is open. Windows deletes
/// it then, also when this program is stopped.
fn lock(path: &Path) -> io::Result<File> {
    const DELETE_ON_CLOSE: u32 = 0x0400_0000;
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false).share_mode(0).custom_flags(DELETE_ON_CLOSE);
    let start = Instant::now();
    let mut denied = 0;
    loop {
        let error = match options.open(path) {
            Ok(file) => return Ok(file),
            Err(error) => error,
        };
        let is_over = match error.raw_os_error() {
            Some(SHARING_VIOLATION) => start.elapsed() > Duration::from_secs(20),
            // This also happens for a moment while the file of another build is being deleted.
            Some(ACCESS_DENIED) => {
                denied += 1;
                denied > 100
            }
            _ => true,
        };
        if is_over {
            return Err(error);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
