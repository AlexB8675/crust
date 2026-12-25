//! Checks the exact errors and warnings for every program in `tests/ui`.
//!
//! The expected output is in the `.stderr` file beside each program. `CRUST_BLESS=1 cargo test --test ui`
//! writes these files again; read them before committing. A program that starts with `// build` is built
//! instead of checked.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

use common::text;
use crust_codegen::Profile;
use crust_diagnostics::Code;
use crust_driver::Session;

#[test]
fn errors_look_as_expected() {
    let bless = std::env::var_os("CRUST_BLESS").is_some();
    let mut problems = Vec::new();
    for source in common::sources("ui") {
        let is_built = fs::read_to_string(&source).unwrap().starts_with("// build");
        // From inside the folder, so that messages have short paths.
        let output = Command::new(env!("CARGO_BIN_EXE_crust"))
            .current_dir(source.parent().unwrap())
            .arg(if is_built { "build" } else { "check" })
            .arg(source.file_name().unwrap())
            .output()
            .unwrap();
        let found = text(&output.stderr);
        let code = i32::from(found.contains("error["));
        assert_eq!(output.status.code(), Some(code), "{}: {found}", source.display());
        assert!(!found.is_empty(), "nothing is wrong with {}", source.display());

        let expected_path = source.with_extension("stderr");
        if bless {
            fs::write(&expected_path, &found).unwrap();
        }
        let expected = fs::read(&expected_path).map(|bytes| text(&bytes)).unwrap_or_default();
        if found != expected {
            problems.push(format!("{}\nexpected:\n{expected}\nfound:\n{found}", source.display()));
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

#[test]
fn every_code_is_tested() {
    let projects = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/projects");
    let projects = fs::read_dir(projects).unwrap().map(|entry| entry.unwrap().path().join("expected.txt"));
    let programs = common::sources("ui").into_iter().map(|source| source.with_extension("stderr"));
    let expected = programs.chain(projects);
    let all: String = expected.map(|path| fs::read_to_string(path).unwrap_or_default()).collect();
    let is_missing = |code: &&Code| !all.contains(&format!("{}[{}]", code.severity().name(), code.as_str()));
    let missing: Vec<_> = Code::ALL.iter().filter(is_missing).map(|code| code.as_str()).collect();
    assert!(missing.is_empty(), "nothing in tests/ui or tests/projects gives {missing:?}");
}

/// The codes of the errors in a program, which is written to `folder` first. Only a few need the linker, which takes
/// longer than everything else.
fn codes(folder: &Path, source: &str, is_linked: bool) -> Vec<Code> {
    let mut session = Session::default();
    let project = crust_driver::open(&mut session, Some(&common::write_files(folder, source)));
    let cpu = "x86-64".into();
    let request = crust_driver::BuildRequest {
        profile: Profile::Debug,
        cpu,
        ignore_restrict: false,
        debug_info: true,
        output: None,
    };
    // Generating code finds the errors about `main` too, without needing the linker.
    let stage = crust_driver::Dump::LlvmIr;
    let _ = crust_syntax::with_deep_stack(|| {
        let project = project?;
        if is_linked {
            return crust_driver::build(&mut session, &project, &request).map(|_| ());
        }
        crust_driver::dump(&mut session, &project, &request, stage).map(|_| ())
    });
    std::mem::take(&mut session.diagnostics).into_sorted().iter().map(|error| error.code).collect()
}

#[test]
fn examples_on_the_error_pages_are_right() {
    let folder = common::folder("examples");
    let mut problems = Vec::new();
    for code in Code::ALL {
        let name = code.as_str();
        let examples = code.explanation().split("```crust\n").skip(1);
        let examples: Vec<_> = examples.map(|text| text.split("```").next().unwrap()).collect();
        assert_eq!(examples.len(), 2, "{name} needs a wrong example and a right one");
        // One page only hints at its example, which would be too long.
        let wrong = examples[0].replace("1 // ... and thousands more", &("1 + ".repeat(5_000) + "1"));
        let is_linked = *code == Code::E0212;
        let wrong = codes(&folder.join(name).join("wrong"), &wrong, is_linked);
        let right = codes(&folder.join(name).join("right"), examples[1], is_linked);
        // An example about something else may leave out `main`.
        let relevant = |found: Vec<Code>| -> Vec<Code> {
            found.into_iter().filter(|found| found == code || *found != Code::E0205).collect()
        };
        let (wrong, right) = (relevant(wrong), relevant(right));
        if wrong != [*code] || !right.is_empty() {
            problems.push(format!("{name}: the wrong example gives {wrong:?}, the right one {right:?}"));
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

#[test]
fn the_program_in_the_readme_runs() {
    let page = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../README.md");
    let page = fs::read_to_string(page).unwrap();
    let source = page.split_once("```crust\n").unwrap().1.split("```").next().unwrap();
    let file = common::folder("readme").join("hmm.crust");
    fs::write(&file, source).unwrap();
    let output = common::crust(["run", file.to_str().unwrap()]);
    assert_eq!((text(&output.stdout).as_str(), text(&output.stderr).as_str()), ("hmmmmm!", ""));
}

#[test]
fn the_overview_shows_real_output() {
    let page = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/compiler/overview.md");
    let page = fs::read_to_string(page).unwrap();
    let source = page.split_once("```crust\n").unwrap().1.split("```").next().unwrap();
    let file = common::folder("overview").join("area.crust");
    fs::write(&file, source).unwrap();
    for stage in ["ast", "hir", "mir", "llvm-ir"] {
        let output = common::crust(["check", "--release", "--dump", stage, file.to_str().unwrap()]);
        let shown = text(&output.stdout);
        // LLVM's output starts with facts about the module that the page leaves out.
        let shown = &shown[if stage == "llvm-ir" { shown.find("define").unwrap() } else { 0 }..];
        let shown = shown.split("\n\nattributes").next().unwrap().trim_end();
        assert!(page.contains(shown), "the {stage} on the page should be:\n{shown}");
    }
}
