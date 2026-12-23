//! Turns an object file into a program, with the linker of Visual Studio.

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::Path;
use std::{fmt, fs};

/// Why linking failed, ready to be shown.
#[derive(Debug)]
pub struct LinkError(pub String);

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LinkError {}

/// Links an object file with the C library. Replaces `output` if it exists.
pub fn link(object: &Path, output: &Path) -> Result<(), LinkError> {
    // Windows doesn't let anyone delete a program that is running.
    if let Err(error) = fs::remove_file(output)
        && error.kind() != ErrorKind::NotFound
    {
        let output = output.display();
        return Err(LinkError(format!("can't replace `{output}`, it may still be running: {error}")));
    }

    let tool = find_msvc_tools::find_tool("x86_64", "link.exe").ok_or_else(|| {
        LinkError("the linker of Visual Studio was not found; install its C++ build tools".into())
    })?;
    let mut out = OsString::from("/out:");
    out.push(output);
    // `/Brepro` keeps the time out of the program, so that every build gives the same file.
    let result = tool
        .to_command()
        .args(["/nologo", "/Brepro", "/subsystem:console", "/defaultlib:libcmt"])
        .arg(out)
        .arg(object)
        .output()
        .map_err(|error| LinkError(format!("can't start the linker: {error}")))?;
    if result.status.success() {
        return Ok(());
    }
    let details =
        String::from_utf8_lossy(&result.stdout).into_owned() + &String::from_utf8_lossy(&result.stderr);
    Err(LinkError(format!("linking failed\n{}", details.trim())))
}
