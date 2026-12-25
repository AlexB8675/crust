//! Checks the examples on the pages about undefined behaviour in `docs/undefined`: the first one on each page has the
//! mistake, which the compiler can't see, and the second one is right.

mod common;

use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::process::Command;

use common::{PROFILES, Profile, build, crust, folder, side_by_side, text};

/// The names and texts of all pages, in order.
fn pages() -> Vec<(String, String)> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/undefined");
    let files = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
    let name = |path: &Path| path.file_stem().unwrap().to_str().unwrap().to_string();
    let mut pages: Vec<_> = files.map(|path| (name(&path), fs::read_to_string(&path).unwrap())).collect();
    pages.sort();
    pages
}

#[test]
fn examples_on_the_pages_about_undefined_behaviour() {
    let folder = folder("undefined");
    let pages = pages();
    assert_eq!(pages.len(), 11, "the list, and a page for each kind");
    let problems = side_by_side(pages.len(), |index| {
        let (name, page) = &pages[index];
        if name == "README" {
            let missing = pages.iter().filter(|(other, _)| !page.contains(&format!("({other}.md)")));
            let missing = missing.filter(|(other, _)| other != name);
            return missing.map(|(other, _)| format!("the list has no {other}")).collect();
        }
        let parts: Vec<_> = page.split("```").collect();
        let is_example = |part: &&&str| part.starts_with("crust\n");
        let examples: Vec<_> = parts.iter().filter(is_example).map(|part| &part["crust\n".len()..]).collect();
        let [wrong, right] = examples[..] else { return vec![format!("{name} needs two examples")] };
        // The text before the second example says what it returns.
        let before =
            parts[parts.iter().rposition(|part| part.starts_with("crust\n")).unwrap() - 1].replace('\n', " ");
        let returns = before.rsplit_once("This returns ").expect(name).1;
        let returns: String = returns.chars().take_while(char::is_ascii_digit).collect();

        let mut problems = Vec::new();
        for profile in PROFILES {
            build(&folder, &format!("{name}-wrong"), wrong, profile);
            let exe = build(&folder, name, right, profile);
            let code = Command::new(exe).status().unwrap().code();
            if code != returns.parse().ok() {
                problems.push(format!("{name}, {profile:?}: returns {code:?}, not {returns}"));
            }
        }
        problems
    });
    let problems = problems.concat();
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

/// The page about release builds says that the others stop at the mistake.
#[test]
fn other_builds_find_what_release_builds_do_not_check() {
    let folder = folder("not-checked");
    let (_, page) = pages().into_iter().find(|(name, _)| name == "release-builds").unwrap();
    let example = page.split("```crust\n").nth(1).unwrap().split("```").next().unwrap();
    let message = page.split("```\npanic at example.crust:").nth(1).unwrap().lines().next().unwrap();
    for profile in [Profile::Debug, Profile::Dev] {
        let output = Command::new(build(&folder, "example", example, profile)).output().unwrap();
        assert_eq!(output.status.code(), Some(101), "{profile:?}");
        assert!(text(&output.stderr).trim_end().ends_with(message), "{}", text(&output.stderr));
    }
}

/// The page about `restrict` says how to find one that is wrong.
#[test]
fn ignore_restrict_makes_a_wrong_result_disappear() {
    let folder = folder("ignore-restrict");
    let (_, page) = pages().into_iter().find(|(name, _)| name == "restrict").unwrap();
    let example = page.split("```crust\n").nth(1).unwrap().split("```").next().unwrap();
    let (path, exe) = (folder.join("example.crust"), folder.join("example.exe"));
    fs::write(&path, example).unwrap();
    let args = ["build", "--release", "--ignore-restrict", "-o"].map(OsStr::new);
    let built = crust(args.into_iter().chain([exe.as_os_str(), path.as_os_str()]));
    assert!(built.status.success(), "{}", text(&built.stderr));
    assert_eq!(Command::new(exe).status().unwrap().code(), Some(16));
}
