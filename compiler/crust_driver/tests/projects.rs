//! Runs the projects in `tests/projects`, and others that are made here.
//!
//! What a project should do is in its `expected.txt`. `CRUST_BLESS=1 cargo test --test projects` writes these files
//! again; read them before committing.

mod common;

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::{
    PROFILES, Profile, build_and_start, crust, folder, junction, option, output_folder, text, write_files,
};

/// Runs `crust` with a path as its last argument. Returns the exit code, the output and the errors.
fn run(args: &[&str], path: &Path) -> (Option<i32>, String, String) {
    let output = crust(args.iter().map(|arg| arg.as_ref()).chain([path.as_os_str()]));
    (output.status.code(), text(&output.stdout), text(&output.stderr))
}

/// The errors in a project, which `text` describes. See [`write_files`].
fn errors(name: &str, text: &str) -> String {
    let project = write_files(&folder(&format!("projects_{name}")), text);
    let (code, _, errors) = run(&["check"], &project);
    assert_eq!(code, Some(i32::from(errors.contains("error["))), "{name}: {errors}");
    errors
}

#[test]
fn projects_do_what_is_expected() {
    let bless = std::env::var_os("CRUST_BLESS").is_some();
    let exe = folder("projects_built").join("program.exe");
    let all = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/projects");
    let mut projects: Vec<PathBuf> = fs::read_dir(all).unwrap().map(|entry| entry.unwrap().path()).collect();
    projects.sort();
    let mut problems = Vec::new();
    for project in projects {
        for profile in PROFILES {
            let mut args = vec!["run", "-o", exe.to_str().unwrap()];
            args.extend(option(profile).and_then(OsStr::to_str));
            let (code, output, errors) = run(&args, &project);
            let code = code.expect("it ends by itself");
            let found = format!("exit code: {code}\n\noutput:\n{output}\nerrors:\n{errors}");
            let expected_path = project.join("expected.txt");
            if bless && profile == Profile::Debug {
                fs::write(&expected_path, &found).unwrap();
            }
            let expected = fs::read(&expected_path).map(|bytes| text(&bytes)).unwrap_or_default();
            if found != expected {
                let name = project.display();
                problems.push(format!("{name}, {profile:?}\nexpected:\n{expected}\nfound:\n{found}"));
            }
            let built = build_and_start(&project, &exe, profile);
            if (built.status.code(), text(&built.stdout), text(&built.stderr)) != (Some(code), output, errors)
            {
                problems.push(format!("{}, {profile:?}: `crust build` differs", project.display()));
            }
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

#[test]
fn a_project_can_be_anywhere() {
    let files = "// src/main.crust\nuse size::Mass;\nfn main() -> i32 { Mass::new(7).value }\n\
        // src/size.crust\npub struct Mass { pub value: i32 }\n\
        impl Mass { pub fn new(value: i32) -> Mass { Mass { value: value } } }\n";
    let project = write_files(&folder("projects_anywhere").join("mein prögramm"), files);
    assert_eq!(run(&["run"], &project), (Some(7), String::new(), String::new()));
    // From the folder itself, one above, and one inside.
    for (current, path) in
        [("", "."), ("..", "mein prögramm"), ("..", "mein prögramm/"), ("src", ".."), ("src", "../src/..")]
    {
        let mut command = Command::new(env!("CARGO_BIN_EXE_crust"));
        let output = command.current_dir(project.join(current)).args(["run", path]).output().unwrap();
        assert_eq!(output.status.code(), Some(7), "{current}, {path}: {}", text(&output.stderr));
    }
    assert!(project.join("build/run/debug/example.exe").exists());
}

#[test]
fn names_of_files_must_match_exactly() {
    let errors = errors(
        "exact",
        "// src/main.crust\nuse Shapes;\nfn main() { }\n// src/shapes.crust\npub fn area() { }\n",
    );
    assert!(errors.starts_with("error[E0208]"), "{errors}");
    assert!(errors.contains("src/main.crust:1:5") && errors.contains("did you mean `shapes`?"), "{errors}");
    assert!(errors.ends_with("\n1 error\n"), "{errors}");
}

#[test]
fn files_that_cannot_be_modules() {
    let errors = errors(
        "not_modules",
        "// src/main.crust\nfn main() { }\n\
         // src/2d.crust\npub fn area() -> i32 { true }\n\
         // src/match.crust\n\
         // src/i32.crust\n\
         // src/my-shapes/round.crust\npub fn area() -> i32 { 1.5 }\n\
         // src/deep/_.crust\n",
    );
    for (path, help) in [
        ("src/2d.crust", "don't start with a digit"),
        ("src/match.crust", "it is a keyword"),
        ("src/i32.crust", "it is a built-in type"),
        ("src/my-shapes", "names use the letters"),
        ("src/deep/_.crust", "names use the letters"),
    ] {
        let found = errors.split("\n\n").find(|error| error.contains(&format!("--> {path}\n")));
        let found = found.unwrap_or_else(|| panic!("{path}: {errors}"));
        assert!(found.starts_with("error[E0209]") && found.contains(help), "{path}: {found}");
    }
    // What is in them is checked nevertheless.
    assert!(errors.contains("src/2d.crust:1:24") && errors.contains("src/my-shapes/round.crust:1:24"));
    assert!(errors.ends_with("\n7 errors\n"), "{errors}");
}

#[test]
fn files_that_are_no_modules() {
    let project = write_files(
        &folder("projects_other_files"),
        "// src/main.crust\nfn main() -> i32 { 3 }\n\
         // src/.hidden.crust\nbroken\n\
         // src/.git/hooks.crust\nbroken\n\
         // other/more.crust\nbroken\n\
         // build/debug/old.crust\nbroken\n",
    );
    fs::create_dir_all(project.join("src/pictures of cats/2024")).unwrap();
    fs::write(project.join("src/pictures of cats/2024/cat.png"), b"\xff\xd8").unwrap();
    fs::write(project.join("src/notes.txt"), b"broken \xff").unwrap();
    assert_eq!(run(&["run"], &project), (Some(3), String::new(), String::new()));
}

#[test]
fn a_link_that_leads_back() {
    let project = write_files(
        &folder("projects_link"),
        "// src/main.crust\nuse a::b::f;\nfn main() -> i32 { f() }\n// src/a/b.crust\npub fn f() -> i32 { 4 }\n",
    );
    let link = |from: &str, to: &str| junction(&project.join(from), &project.join(to));
    fs::create_dir(project.join("other")).unwrap();
    fs::write(project.join("other/c.crust"), "").unwrap();
    link("src/outside", "other");
    assert_eq!(run(&["run"], &project).0, Some(4), "a link to another folder is fine");

    link("src/a/back", "src");
    let (code, _, errors) = run(&["check"], &project);
    assert_eq!(code, Some(1));
    assert!(errors.starts_with("error[E0209]") && errors.contains("--> src/a/back\n"), "{errors}");
    assert!(errors.ends_with("\n1 error\n"), "{errors}");
}

/// Otherwise links to folders with more links could give any number of modules.
#[test]
fn every_folder_is_part_of_a_project_once() {
    let files = "// src/main.crust\nfn main() { }\n// outside/first/f.crust\n// outside/second/s.crust\n";
    let project = write_files(&folder("projects_links"), files);
    let link = |from: &str, to: &str| junction(&project.join(from), &project.join(to));
    link("src/a", "outside/first");
    link("outside/first/x", "outside/second");
    assert_eq!(run(&["check"], &project), (Some(0), String::new(), String::new()));
    link("outside/first/y", "outside/second");
    link("src/b", "outside/first");
    let (code, _, errors) = run(&["check"], &project);
    assert_eq!(code, Some(1));
    for place in ["src/a/y", "src/b"] {
        assert!(errors.contains(&format!("--> {place}\n")), "{errors}");
    }
    assert!(errors.contains("already") && errors.ends_with("\n2 errors\n"), "{errors}");
    // The link is the mistake, and not the folder, whichever is found first.
    fs::remove_dir(project.join("src/b")).unwrap();
    fs::remove_dir(project.join("outside/first/y")).unwrap();
    fs::create_dir(project.join("src/z")).unwrap();
    fs::write(project.join("src/z/z.crust"), "").unwrap();
    link("src/b", "src/z");
    let (_, _, errors) = run(&["check"], &project);
    assert!(errors.contains("--> src/b\n") && errors.ends_with("\n1 error\n"), "{errors}");
}

#[test]
fn folders_without_a_project() {
    let empty = folder("projects_empty");
    let (code, _, errors) = run(&["check"], &empty);
    assert_eq!(code, Some(2));
    assert!(errors.starts_with("error: there is no `crust.toml` in `"), "{errors}");
    let mut command = Command::new(env!("CARGO_BIN_EXE_crust"));
    let output = command.current_dir(&empty).args(["check", "crust.toml"]).output().unwrap();
    assert_eq!(text(&output.stderr), "error: there is no `crust.toml` in the current folder\n");
}

/// Windows finds a file whatever its case, but other systems don't.
#[test]
fn the_case_of_names_counts() {
    for (name, wrong, right) in [
        ("main", "src/Main.crust", "src/main.crust"),
        ("lib", "src/LIB.crust", "src/lib.crust"),
        ("src", "Src/main.crust", "src/main.crust"),
    ] {
        let errors = errors(
            &format!("case_{name}"),
            &format!("// {wrong}\nfn main() {{ }}\n// crust.toml\nname = \"a\"\n"),
        );
        assert!(errors.contains("error[E0210]") && errors.ends_with("\n1 error\n"), "{errors}");
        assert!(errors.contains(&format!("`{wrong}` must be called `{right}`")), "{errors}");
    }
    let errors = errors("case_ending", "// src/main.crust\nfn main() { }\n");
    assert_eq!(errors, "");
    let project = output_folder().join("projects_case_ending");
    fs::write(project.join("src/other.CRUST"), "").unwrap();
    let (code, _, errors) = run(&["check"], &project);
    assert_eq!(code, Some(1));
    assert!(errors.contains("error[E0209]") && errors.contains("`.crust`"), "{errors}");
    fs::remove_file(project.join("src/other.CRUST")).unwrap();
    assert_eq!(run(&["check"], &project.join("CRUST.TOML")).0, Some(0));
}

#[test]
fn a_project_does_not_replace_its_own_files() {
    let project =
        write_files(&folder("projects_replace"), "// src/main.crust\nfn main() { }\n// src/a.crust\n");
    let target = project.join("src/a.crust");
    let (code, _, errors) = run(&["build", "-o", target.to_str().unwrap()], &project);
    assert_eq!(code, Some(2));
    assert!(errors.contains("would replace"), "{errors}");
    assert_eq!(fs::read(&target).unwrap(), b"");
}

#[test]
fn trees_of_several_files_have_their_paths() {
    let project = write_files(
        &folder("projects_dump"),
        "// src/main.crust\nuse a::S;\nfn main() { }\n// src/a.crust\npub struct S { x: i32 }\nfn f(s: S) { }\n",
    );
    let (code, ast, _) = run(&["check", "--dump=ast"], &project);
    assert_eq!(code, Some(0));
    let want =
        "// src/main.crust\n(use a::S)\n(fn main () (block))\n\n// src/a.crust\n(pub struct S (x i32))\n";
    assert!(ast.starts_with(want), "{ast}");
    let (_, hir, _) = run(&["check", "--dump=hir"], &project);
    assert!(hir.contains("struct a::S") && hir.contains("fn a::f(s: a::S)"), "{hir}");
}

#[test]
fn a_panic_names_the_file_in_the_project() {
    let project = write_files(
        &folder("projects_panic"),
        "// src/main.crust\nuse deep::inner::fail;\nfn main() { fail(); }\n\
         // src/deep/inner.crust\npub fn fail() {\n    panic!(\"over\");\n}\n",
    );
    let (_, _, errors) = run(&["run"], &project);
    assert!(errors.contains("src/deep/inner.crust:2:5"), "{errors}");
}
