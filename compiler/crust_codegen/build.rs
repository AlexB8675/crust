//! Finds LLVM and links to it.

use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=CRUST_LLVM_DIR");
    let Some(llvm) = find_llvm() else {
        eprintln!("LLVM 23 was not found.");
        eprintln!(
            "Set CRUST_LLVM_DIR to its folder, or add its `bin` folder, which holds LLVM-C.dll, to PATH."
        );
        std::process::exit(1);
    };
    println!("cargo:rustc-link-search=native={}", llvm.join("lib").display());
    println!("cargo:rustc-link-lib=dylib=LLVM-C");
}

/// The folder that holds LLVM's `bin` and `lib` folders.
fn find_llvm() -> Option<PathBuf> {
    if let Some(folder) = env::var_os("CRUST_LLVM_DIR") {
        return Some(folder.into());
    }
    let path = env::var_os("PATH")?;
    let bin = env::split_paths(&path).find(|folder| folder.join("LLVM-C.dll").is_file())?;
    Some(bin.parent()?.to_path_buf())
}
