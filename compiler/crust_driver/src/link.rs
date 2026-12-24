//! Turns an object file into a program, with the linker of Visual Studio.

use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use crust_source::{Span, display_path};

use crate::libraries::LinkedLibrary;

/// Why linking failed.
#[derive(Debug)]
pub enum LinkError {
    /// The linker can't open a library, which is listed in a `crust.toml` at this place.
    Library { listed: Span, name: String, problem: String },
    /// Something else, ready to be shown.
    Other(String),
}

/// Links an object file with C libraries, the standard one included. Replaces `output` if it exists.
pub fn link(object: &Path, output: &Path, libraries: &[LinkedLibrary]) -> Result<(), LinkError> {
    let failed = |problem| Err(LinkError::Other(problem));
    // Windows doesn't let anyone delete a program that is running.
    if let Err(error) = fs::remove_file(output)
        && error.kind() != ErrorKind::NotFound
    {
        let output = display_path(output);
        return failed(format!("can't replace `{output}`, it may still be running: {error}"));
    }

    let Some(tool) = find_msvc_tools::find_tool("x86_64", "link.exe") else {
        return failed("the linker of Visual Studio was not found; install its C++ build tools".into());
    };
    let whole = |path: &Path| std::path::absolute(path).unwrap_or_else(|_| path.into());
    let mut out = OsString::from("/out:");
    out.push(whole(output));
    let object = whole(object);
    // `/Brepro` keeps the time out of the program, so that every build gives the same file.
    let result = tool
        .to_command()
        // It looks for libraries in the current folder first, which must not change what is built.
        .current_dir(object.parent().unwrap_or(Path::new(".")))
        .args(["/nologo", "/Brepro", "/subsystem:console", "/defaultlib:libcmt"])
        .arg(out)
        .arg(&object)
        .args(libraries.iter().map(|library| &library.argument))
        .output();
    let result = match result {
        Ok(result) if result.status.success() => return Ok(()),
        Ok(result) => result,
        Err(error) => return failed(format!("can't start the linker: {error}")),
    };
    let details =
        String::from_utf8_lossy(&result.stdout).into_owned() + &String::from_utf8_lossy(&result.stderr);
    for LinkedLibrary { argument, listed } in libraries {
        let name = argument.display().to_string();
        // The numbers of "cannot open input file" and "cannot open file".
        let mut problems =
            details.lines().filter(|line| line.contains("LNK1181") || line.contains("LNK1104"));
        if let Some(problem) = problems.find(|line| line.contains(&name)) {
            return Err(LinkError::Library { listed: *listed, name, problem: problem.trim().into() });
        }
    }
    failed(format!("linking failed\n{}", details.trim()))
}
