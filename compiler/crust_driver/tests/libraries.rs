//! Tests of `crust.toml`, libraries and C libraries.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::{crust, folder, text, write_files};

/// Runs `crust` in a folder. Returns the exit code, the output and the errors.
fn run_in(folder: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_crust")).current_dir(folder).args(args).output().unwrap();
    (output.status.code(), text(&output.stdout), text(&output.stderr))
}

/// Checks the project `app` in a folder with the files that `text` describes. See [`write_files`].
fn check(test: &str, text: &str) -> (Option<i32>, String) {
    let folder = write_files(&folder(&format!("libraries_{test}")), text);
    let (code, output, errors) = run_in(&folder.join("app"), &["check"]);
    assert_eq!(output, "");
    (code, errors)
}

const MAIN: &str = "// app/src/main.crust\nfn main() { }\n";
const JSON: &str =
    "// json/crust.toml\nname = \"json\"\n// json/src/lib.crust\npub fn parse() -> i32 { 1 }\n";

#[test]
fn mistakes_in_a_manifest() {
    let json_too = "// other/crust.toml\nname = \"json\"\n// other/src/lib.crust\n";
    let cases = [
        ("empty", "", "", "crust.toml:1:1", "name"),
        ("bad_name", "name = \"2d\"", "", "crust.toml:1:8", "`2d` can't be the name of a project"),
        ("keyword", "name = \"match\"", "", "crust.toml:1:8", "keyword"),
        ("unknown_key", "nmae = \"a\"", "", "crust.toml:1:1", "nmae"),
        ("wrong_type", "name = 1", "", "crust.toml:1:8", "string"),
        ("broken_text", "name = \"a", "", "crust.toml:1:", ""),
        ("no_folder", "name = \"a\"\nlibraries = [\"../jsn\"]", JSON, "crust.toml:2:14", "`../jsn`"),
        (
            "no_manifest",
            "name = \"a\"\nlibraries = [\"src\"]",
            "",
            "crust.toml:2:14",
            "no `crust.toml` in `src`",
        ),
        (
            "not_a_library",
            "name = \"a\"\nlibraries = [\"../b\"]",
            "// b/crust.toml\nname = \"b\"\n// b/src/main.crust\n",
            "crust.toml:2:14",
            "src/lib.crust",
        ),
        (
            "same_name",
            "name = \"a\"\nlibraries = [\"../json\", \"../other\"]",
            &[JSON, json_too].concat(),
            "../other/crust.toml:1:8",
            "`json`",
        ),
        ("own_name", "name = \"json\"\nlibraries = [\"../json\"]", JSON, "../json/crust.toml:1:8", "`json`"),
        ("itself", "name = \"a\"\nlibraries = [\"\"]", "", "crust.toml:2:14", "uses itself"),
        (
            "module_name",
            "name = \"a\"\nlibraries = [\"../json\"]",
            &[JSON, "// app/src/json.crust\n"].concat(),
            "crust.toml:2:14",
            "src/json.crust",
        ),
        ("no_c_library", "name = \"a\"\nlink = [\"lib/a.lib\"]", "", "crust.toml:2:9", "`lib/a.lib`"),
        ("option", "name = \"a\"\nlink = [\"-force\"]", "", "crust.toml:2:9", "`-force`"),
    ];
    for (name, manifest, others, place, part) in cases {
        let files = format!("// app/crust.toml\n{manifest}\n{MAIN}{others}");
        let (code, errors) = check(name, &files);
        assert_eq!(code, Some(1), "{name}: {errors}");
        assert!(errors.starts_with("error[E0210]"), "{name}: {errors}");
        assert!(errors.contains(&format!("--> {place}")), "{name}: {errors}");
        assert!(errors.contains(part) && errors.ends_with("\n1 error\n"), "{name}: {errors}");
    }
}

#[test]
fn a_manifest_that_is_not_text() {
    let project = write_files(&folder("libraries_not_text"), "// app/src/main.crust\nfn main() { }\n");
    fs::write(project.join("app/crust.toml"), b"name = \"a\"\n# \xff\n").unwrap();
    let (code, _, errors) = run_in(&project.join("app"), &["check"]);
    assert_eq!(code, Some(1));
    assert!(errors.contains("error[E0210]") && errors.contains("crust.toml:2:3"), "{errors}");
}

#[test]
fn a_program_or_a_library() {
    let manifest = "// app/crust.toml\nname = \"app\"\n";
    let (code, errors) = check("both", &format!("{manifest}{MAIN}// app/src/lib.crust\n"));
    assert_eq!(code, Some(1));
    assert!(errors.starts_with("error[E0210]") && errors.contains("both"), "{errors}");
    let (code, errors) = check("neither", &format!("{manifest}// app/src/other.crust\nbroken\n"));
    assert_eq!(code, Some(1));
    assert!(errors.starts_with("error[E0210]") && errors.contains("neither"), "{errors}");
    assert!(errors.ends_with("\n1 error\n"), "{errors}");
}

#[test]
fn an_item_with_the_name_of_a_library() {
    let files = format!(
        "// app/crust.toml\nname = \"app\"\nlibraries = [\"../json\"]\n\
         // app/src/main.crust\nuse json::parse;\nfn main() {{ parse(); }}\n{JSON}"
    );
    assert_eq!(check("no_clash", &files), (Some(0), String::new()));
    // Together with a `use` of the library itself, it is still one mistake.
    for (name, items) in [("used_first", "use json; fn json() { }"), ("used_last", "fn json() { } use json;")]
    {
        let (_, errors) = check(name, &files.replace("fn main", &format!("{items}\nfn main")));
        assert!(errors.starts_with("error[E0210]") && errors.ends_with("\n1 error\n"), "{errors}");
    }
    let (code, errors) = check("item_name", &files.replace("fn main", "fn json() { }\nfn main"));
    assert_eq!(code, Some(1));
    assert!(errors.starts_with("error[E0210]") && errors.contains("--> crust.toml:2:14"), "{errors}");
    assert!(errors.contains("src/main.crust:2:4") && errors.ends_with("\n1 error\n"), "{errors}");
}

#[test]
fn libraries_in_a_circle_show_every_step() {
    let files = "// app/crust.toml\nname = \"app\"\nlibraries = [\"../a\"]\n// app/src/main.crust\nfn main() { }\n\
        // a/crust.toml\nname = \"a\"\nlibraries = [\"../b\"]\n// a/src/lib.crust\n\
        // b/crust.toml\nname = \"b\"\nlibraries = [\"../c/\"]\n// b/src/lib.crust\n\
        // c/crust.toml\nname = \"c\"\nlibraries = [\"../a/../a\"]\n// c/src/lib.crust\n";
    let (code, errors) = check("circle", files);
    assert_eq!(code, Some(1));
    assert!(errors.ends_with("\n1 error\n"), "{errors}");
    for path in ["../a/crust.toml:2:14", "../b/crust.toml:2:14", "../c/crust.toml:2:14"] {
        assert!(errors.contains(path), "{errors}");
    }
}

#[test]
fn one_library_used_twice_is_loaded_once() {
    // `text` is used by both, under two different paths. Its struct is the same type for both.
    let files = "// app/crust.toml\nname = \"app\"\nlibraries = [\"../json\", \"../libs/text\"]\n\
        // app/src/main.crust\nuse json; use text::Text;\nfn main() -> i32 { let t: Text = json::make(); t.size }\n\
        // json/crust.toml\nname = \"json\"\nlibraries = [\"../app/../libs/text/\"]\n\
        // json/src/lib.crust\nuse text::Text;\npub fn make() -> Text { Text { size: 5 } }\n\
        // libs/text/crust.toml\nname = \"text\"\n\
        // libs/text/src/lib.crust\npub struct Text { pub size: i32 }\nfn wrong() -> i32 { true }\n";
    let folder = write_files(&folder("libraries_shared"), files);
    let (_, _, errors) = run_in(&folder.join("app"), &["run"]);
    assert!(errors.contains("--> ../libs/text/src/lib.crust:2:21"), "{errors}");
    assert!(errors.ends_with("\n1 error\n"), "{errors}");
    fs::write(folder.join("libs/text/src/lib.crust"), "pub struct Text { pub size: i32 }").unwrap();
    assert_eq!(run_in(&folder.join("app"), &["run"]), (Some(5), String::new(), String::new()));
}

#[test]
fn libraries_see_only_what_they_list() {
    let files = |json_uses: &str, json: &str| {
        format!(
            "// app/crust.toml\nname = \"app\"\nlibraries = [\"../json\", \"../text\"]\n\
             // app/src/main.crust\npub fn helper() {{ }}\nfn main() {{ }}\n\
             // json/crust.toml\nname = \"json\"\n{json_uses}\n// json/src/lib.crust\n{json}\n\
             // text/crust.toml\nname = \"text\"\n// text/src/lib.crust\npub fn trim() {{ }}\n"
        )
    };
    let listed = "libraries = [\"../text\"]";
    assert_eq!(check("listed", &files(listed, "use text::trim;")), (Some(0), String::new()));
    for (name, code) in
        [("not_listed", "use text::trim;"), ("program", "use app::helper;"), ("item", "use helper;")]
    {
        let (code, errors) = check(name, &files("", code));
        assert_eq!(code, Some(1));
        assert!(
            errors.starts_with("error[E0208]") && errors.contains("../json/src/lib.crust:1:5"),
            "{errors}"
        );
    }
}

#[test]
fn finds_the_project_from_inside() {
    let files =
        "// crust.toml\nname = \"app\"\n// src/main.crust\nfn main() -> i32 { 6 }\n// src/deep/er/a.crust\n";
    let project = write_files(&folder("libraries_inside"), files);
    for (inside, up) in [("", ""), ("src", "../"), ("src/deep/er", "../../../")] {
        let folder = project.join(inside);
        assert_eq!(run_in(&folder, &["run"]), (Some(6), String::new(), String::new()));
        assert_eq!(run_in(&folder, &["build"]).2, format!("built {up}build/debug/app.exe\n"));
    }
    // One in between is nearer.
    fs::write(project.join("src/deep/crust.toml"), "name = 3").unwrap();
    assert!(run_in(&project.join("src/deep/er"), &["check"]).2.contains("--> crust.toml:1:8"));

    // The temporary folder of the system isn't in a project, unlike the one for tests.
    let (code, _, errors) = run_in(&std::env::temp_dir(), &["check"]);
    assert_eq!(code, Some(2));
    assert!(errors.contains("no `crust.toml` here or in a folder above"), "{errors}");
}

#[test]
fn a_library_can_only_be_checked() {
    let project = write_files(&folder("libraries_only"), &JSON.replace("json/", ""));
    assert_eq!(run_in(&project, &["check"]), (Some(0), String::new(), String::new()));
    assert!(run_in(&project, &["check", "--dump=mir"]).1.contains("fn json::parse"));
    for args in [&["build"][..], &["run"], &["check", "--dump=llvm-ir"]] {
        let (code, _, errors) = run_in(&project, args);
        assert_eq!(code, Some(2), "{errors}");
        assert!(errors.contains("`json` is a library, which can only be checked"), "{errors}");
    }
    assert!(!project.join("build").exists());
}

#[test]
fn links_c_libraries() {
    let files = "// crust.toml\nname = \"app\"\nlink = [\"user32.lib\"]\n\
        // src/main.crust\nextern \"C\" { fn GetSystemMetrics(index: i32) -> i32; }\n\
        fn main() -> i32 { if GetSystemMetrics(0) > 0 { 3 } else { 4 } }\n";
    let project = write_files(&folder("libraries_c"), files);
    assert_eq!(run_in(&project, &["run"]), (Some(3), String::new(), String::new()));

    // The linker looks for this one, so it isn't found before.
    fs::write(project.join("crust.toml"), "name = \"app\"\nlink = [\"user32.lib\", \"no_such.lib\"]")
        .unwrap();
    assert_eq!(run_in(&project, &["check"]).0, Some(0));
    let (code, _, errors) = run_in(&project, &["build"]);
    assert_eq!(code, Some(1), "{errors}");
    assert!(errors.starts_with("error[E0210]") && errors.contains("--> crust.toml:2:23"), "{errors}");
    assert!(errors.contains("LNK1181"), "{errors}");
}

/// Makes a C library that has the function `helper`.
fn c_library(path: &Path) {
    let folder = path.parent().unwrap();
    fs::create_dir_all(folder).unwrap();
    fs::write(folder.join("helper.c"), "int helper(int a) { return a + 1; }").unwrap();
    for (tool, args) in [
        ("cl.exe", vec!["/nologo".into(), "/c".into(), "helper.c".into()]),
        ("lib.exe", vec!["/nologo".into(), "helper.obj".into(), format!("/out:{}", path.display())]),
    ] {
        let mut tool = find_msvc_tools::find_tool("x86_64", tool).unwrap().to_command();
        let output = tool.current_dir(folder).args(args).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    }
}

#[test]
fn links_what_a_library_needs() {
    let files = "// app/crust.toml\nname = \"app\"\nlibraries = [\"../json lib\"]\n\
        // app/src/main.crust\nuse json;\nfn main() -> i32 { json::next(7) }\n\
        // json lib/crust.toml\nname = \"json\"\nlink = [\"extra/helper.lib\", \"extra\\\\helper.lib\"]\n\
        // json lib/src/lib.crust\nextern \"C\" { fn helper(a: i32) -> i32; }\npub fn next(a: i32) -> i32 { helper(a) }\n";
    let folder = write_files(&folder("libraries_helper"), files);
    c_library(&folder.join("json lib/extra/helper.lib"));
    assert_eq!(run_in(&folder.join("app"), &["run"]), (Some(8), String::new(), String::new()));
    let (code, _, errors) = run_in(&folder, &["run", "app", "--release"]);
    assert_eq!((code, errors.as_str()), (Some(8), ""));
}

#[test]
fn a_library_on_another_drive() {
    let outside = std::env::temp_dir().join(format!("crust-library-{}", std::process::id()));
    let project = folder("libraries_drive");
    let prefix =
        |path: &Path| fs::canonicalize(path).unwrap().components().next().unwrap().as_os_str().to_owned();
    write_files(
        &outside,
        "// json/crust.toml\nname = \"json\"\n// json/src/lib.crust\npub fn parse() -> i32 { true }\n",
    );
    let library = outside.join("json").to_str().unwrap().replace('\\', "/");
    write_files(
        &project,
        &format!(
            "// crust.toml\nname = \"app\"\nlibraries = [\"{library}\"]\n// src/main.crust\nfn main() {{ }}\n"
        ),
    );
    let (code, _, errors) = run_in(&project, &["check"]);
    let is_other_drive = prefix(&outside) != prefix(&project);
    fs::remove_dir_all(&outside).unwrap();
    assert_eq!(code, Some(1), "{errors}");
    assert!(errors.contains("json/src/lib.crust:1:25"), "{errors}");
    if is_other_drive {
        assert!(errors.contains("--> json/src/lib.crust:1:25"), "{errors}");
    }
}

#[test]
fn output_can_be_a_folder() {
    let files = "// crust.toml\nname = \"app\"\n// src/main.crust\nfn main() -> i32 { 2 }\n";
    let project = write_files(&folder("libraries_output"), files);
    fs::create_dir(project.join("there")).unwrap();
    for (given, exe) in [
        ("out/", "out/app.exe"),
        ("deep\\er\\", "deep/er/app.exe"),
        ("there", "there/app.exe"),
        ("named", "named.exe"),
        ("other.exe", "other.exe"),
    ] {
        assert_eq!(
            run_in(&project, &["build", "-o", given]),
            (Some(0), String::new(), format!("built {exe}\n"))
        );
        assert_eq!(Command::new(project.join(exe)).status().unwrap().code(), Some(2));
    }
    // A folder with a dot in its name isn't a program either.
    fs::create_dir(project.join("v1.2")).unwrap();
    assert_eq!(run_in(&project, &["build", "-o", "v1.2"]).2, "built v1.2/app.exe\n");
}

#[test]
fn a_project_can_be_given_by_its_manifest() {
    let files = "// crust.toml\nname = \"app\"\n// src/main.crust\nfn main() -> i32 { 2 }\n";
    let project: PathBuf = write_files(&folder("libraries_manifest"), files);
    assert_eq!(run_in(&project, &["run", "crust.toml"]).0, Some(2));
    assert_eq!(crust(["run".as_ref(), project.join("crust.toml").as_os_str()]).status.code(), Some(2));
}

#[test]
fn a_file_of_a_project_on_its_own_has_no_modules() {
    let files = "// src/main.crust\nuse a::f;\nfn main() { f(); }\n// src/a.crust\npub fn f() { }\n";
    let project = write_files(&folder("libraries_one_file"), files);
    let (code, _, errors) = run_in(&project, &["check", "src/main.crust"]);
    assert_eq!(code, Some(1));
    assert!(
        errors.contains("error[E0208]") && errors.contains("give the folder with the `crust.toml` instead"),
        "{errors}"
    );
}
