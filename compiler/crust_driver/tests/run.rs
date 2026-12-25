//! Builds and runs every program in `tests/run`. Comments at the top of each file say what must happen:
//!
//! - `// exit: N` is the exit code, 0 if it isn't given.
//! - `// stdout: TEXT` is a line that the program prints. Together, these lines are everything it prints, except
//!   for spaces and empty lines at the end.
//! - `// stderr: TEXT` is a part of what it prints to the error stream. Without it, nothing may be printed.
//! - `// undefined: REASON` says that anything could happen, so the program isn't built or run.
//!
//! With `release` in front, as in `// release exit: 7`, a line is only for release builds, and with `checked` for the
//! others, which check the program while it runs.
//!
//! `crust run` leaves debug information out, so each program is also built with it.

mod common;

use std::path::Path;

use common::{PROFILES, Profile, option};

/// What is wrong with one program in one build, if anything.
fn problem(source: &Path, profile: Profile, command: &str) -> Option<String> {
    let content = std::fs::read_to_string(source).unwrap();
    let kind = if profile.has_checks() { "checked" } else { "release" };
    let expected = |key: &str| -> Vec<&str> {
        let comments = content.lines().map_while(|line| line.strip_prefix("// "));
        let own = comments.map(|line| line.strip_prefix(kind).map_or(line, str::trim_start));
        own.filter_map(|line| line.strip_prefix(key)?.strip_prefix(": ")).collect()
    };

    if !expected("undefined").is_empty() {
        return None;
    }
    let name = source.file_stem().unwrap().to_str().unwrap();
    let exe = common::output_folder().join(format!("{command}-{name}-{}.exe", profile.name()));
    let output = if command == "run" {
        let args = ["run".as_ref(), source.as_os_str(), "-o".as_ref(), exe.as_os_str()];
        common::crust(args.into_iter().chain(option(profile)))
    } else {
        common::build_and_start(source, &exe, profile)
    };
    let (stdout, stderr) = (common::text(&output.stdout), common::text(&output.stderr));

    let exit = expected("exit").first().map_or(0, |code| code.parse().unwrap());
    let wanted = expected("stderr");
    let is_right = output.status.code() == Some(exit)
        && stdout.trim_end() == expected("stdout").join("\n").trim_end()
        && wanted.iter().all(|text| stderr.contains(text))
        && stderr.is_empty() == wanted.is_empty();
    let found = || {
        let code = output.status.code();
        format!("{name} (crust {command}, {profile:?}): exit {code:?}\nstdout: {stdout}\nstderr: {stderr}")
    };
    (!is_right).then(found)
}

#[test]
fn programs_do_what_their_comments_say() {
    let sources = common::sources("run");
    std::fs::create_dir_all(common::output_folder()).unwrap();
    let ways = PROFILES.map(|profile| [(profile, "run"), (profile, "build")]).concat();
    let runs: Vec<_> = sources.iter().flat_map(|source| ways.iter().map(move |way| (source, way))).collect();
    let problems: Vec<_> = std::thread::scope(|scope| {
        let running: Vec<_> =
            runs.iter().map(|(source, way)| scope.spawn(move || problem(source, way.0, way.1))).collect();
        running.into_iter().filter_map(|run| run.join().unwrap()).collect()
    });
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}
