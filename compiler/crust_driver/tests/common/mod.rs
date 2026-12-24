//! What the tests of the `crust` command share. Each file of tests uses only a part of it.

#![allow(dead_code)]

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Runs `crust` and waits for it.
pub fn crust<A: AsRef<OsStr>>(args: impl IntoIterator<Item = A>) -> Output {
    Command::new(env!("CARGO_BIN_EXE_crust")).args(args).output().expect("`crust` starts")
}

/// Where the tests write their files. `cargo test` and `cargo test --release` can run at the same time.
pub fn output_folder() -> PathBuf {
    let folder = if cfg!(debug_assertions) { "debug" } else { "release" };
    Path::new(env!("CARGO_TARGET_TMPDIR")).join(folder)
}

/// An empty folder for one test.
pub fn folder(name: &str) -> PathBuf {
    let folder = output_folder().join(name);
    if folder.exists() {
        fs::remove_dir_all(&folder).unwrap();
    }
    fs::create_dir_all(&folder).unwrap();
    folder
}

/// The sources in one of the folders in `tests/`, in order.
pub fn sources(folder: &str) -> Vec<PathBuf> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests").join(folder);
    let files = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
    let mut sources: Vec<_> = files.filter(|path| path.extension() == Some(OsStr::new("crust"))).collect();
    sources.sort();
    assert!(!sources.is_empty());
    sources
}

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap().replace("\r\n", "\n")
}

/// The SplitMix64 generator: the same seed always gives the same numbers.
pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    pub fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }

    pub fn pick<'a>(&mut self, choices: &[&'a str]) -> &'a str {
        choices[self.below(choices.len())]
    }
}

/// Runs `work` for each number below `count`, several at a time.
pub fn side_by_side<T: Send>(count: usize, work: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |count| count.get().min(8));
    let mut results: Vec<(usize, T)> = std::thread::scope(|scope| {
        let run = || {
            std::iter::from_fn(|| Some(next.fetch_add(1, Ordering::Relaxed)).filter(|index| *index < count))
                .map(|index| (index, work(index)))
                .collect::<Vec<_>>()
        };
        let running: Vec<_> = (0..threads).map(|_| scope.spawn(run)).collect();
        running.into_iter().flat_map(|thread| thread.join().unwrap()).collect()
    });
    results.sort_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
}

pub fn build(folder: &Path, name: &str, source: &str, release: bool) -> PathBuf {
    let (path, exe) = (folder.join(format!("{name}.crust")), folder.join(format!("{name}{release}.exe")));
    fs::write(&path, source).unwrap();
    let mut args = vec!["build".as_ref(), path.as_os_str(), "-o".as_ref(), exe.as_os_str()];
    if release {
        args.push("--release".as_ref());
    }
    let built = crust(args);
    assert!(built.status.success(), "{}", text(&built.stderr));
    exe
}
