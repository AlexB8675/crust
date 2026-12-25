//! Reads the command line.

use std::ffi::OsString;
use std::path::PathBuf;

use crust_codegen::{DEFAULT_CPU, Profile};
use crust_diagnostics::Code;

use crate::pipeline::{BuildRequest, Dump};

pub const USAGE: &str = "\
Usage: crust <command>

Commands:
  build [PATH]    Build a program, with debug information
  run [PATH]      Build a program without debug information, and run it
  check [PATH]    Look for errors without building
  explain CODE    Explain an error, such as E0300
  help            Show this text

PATH is a `.crust` file or the folder of a project, which has a `crust.toml`. Without it, crust takes
the project that the current folder is in.

Options for build, run and check:
  --dev           Optimize the program, and let it check itself like a debug build
  --release       Optimize the program, and leave the checks out: integers wrap, and other
                  mistakes, such as an index out of range, can do anything
  --cpu NAME      Build for x86-64, x86-64-v2, x86-64-v3 (default), x86-64-v4 or native
  --ignore-restrict
                  Optimize as if no parameter was `restrict`. If that makes a wrong result
                  disappear, one of them breaks its promise
  --dump STAGE    Print what the compiler made of the program, and stop:
                  ast, hir, mir, mir-graph or llvm-ir
  -o PATH         Where to put the program: a file, or a folder. The default is build/debug,
                  build/dev or build/release, in the project or beside the source file. For
                  `run`, it is build/run/debug and so on
";

#[derive(Debug)]
pub enum Command {
    Help,
    Version,
    Explain(Code),
    Compile(Compile),
}

#[derive(Debug)]
pub struct Compile {
    pub action: Action,
    /// The file or the folder of the program, if one is given.
    pub path: Option<PathBuf>,
    pub dump: Option<Dump>,
    pub request: BuildRequest,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Build,
    Run,
    Check,
}

/// Reads the arguments after `crust`. The error says what is wrong with them.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let command = args.next().ok_or("a command is missing")?;
    match command.to_str() {
        Some("build") => compile(Action::Build, args),
        Some("run") => compile(Action::Run, args),
        Some("check") => compile(Action::Check, args),
        Some("explain") => explain(args.next()),
        Some("help" | "--help" | "-h") => Ok(Command::Help),
        Some("version" | "--version" | "-V") => Ok(Command::Version),
        _ => Err(format!("unknown command `{}`", command.display())),
    }
}

fn explain(code: Option<OsString>) -> Result<Command, String> {
    let name = code.ok_or("`crust explain` needs an error code, such as E0300")?;
    let name = name.display().to_string().to_uppercase();
    let code = Code::ALL.iter().find(|code| code.as_str() == name);
    code.map(|code| Command::Explain(*code)).ok_or(format!("there is no error `{name}`"))
}

fn compile(action: Action, mut args: impl Iterator<Item = OsString>) -> Result<Command, String> {
    let mut path = None;
    let mut dump = None;
    let mut request = BuildRequest {
        profile: Profile::Debug,
        cpu: DEFAULT_CPU.into(),
        ignore_restrict: false,
        // It takes long, and nobody debugs a program that is started right away.
        debug_info: action != Action::Run,
        output: None,
    };
    while let Some(arg) = args.next() {
        // A path may contain anything, but options are plain text: `--name`, `--name value` or `--name=value`.
        let text = arg.to_str().unwrap_or_default();
        let (name, given) = match text.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(OsString::from(value))),
            _ => (text, None),
        };
        if given.is_some() && matches!(name, "--dev" | "--release" | "--ignore-restrict" | "--help") {
            return Err(format!("`{name}` takes no value"));
        }
        let value = |what| {
            let value = given.or_else(|| args.next()).filter(|value| !value.is_empty());
            value.ok_or(format!("`{name}` needs {what}"))
        };
        match name {
            "--dev" => choose(&mut request.profile, Profile::Dev)?,
            "--release" => choose(&mut request.profile, Profile::Release)?,
            "--ignore-restrict" => request.ignore_restrict = true,
            "--cpu" => request.cpu = value("the name of a processor")?.display().to_string(),
            "--dump" => dump = Some(stage(&value("a stage")?)?),
            "-o" => request.output = Some(value("a path")?.into()),
            "--help" | "-h" => return Ok(Command::Help),
            _ if name.starts_with('-') => return Err(format!("unknown option `{text}`")),
            _ if path.is_some() => {
                return Err(format!("only one program can be given, but `{text}` is another"));
            }
            _ => path = Some(PathBuf::from(&arg)),
        }
    }
    Ok(Command::Compile(Compile { action, path, dump, request }))
}

/// Sets the profile, unless there is an option for another one already.
fn choose(profile: &mut Profile, wanted: Profile) -> Result<(), String> {
    if *profile != Profile::Debug && *profile != wanted {
        return Err("only one of `--dev` and `--release` can be given".into());
    }
    *profile = wanted;
    Ok(())
}

fn stage(name: &OsString) -> Result<Dump, String> {
    match name.to_str() {
        Some("ast") => Ok(Dump::Ast),
        Some("hir") => Ok(Dump::Hir),
        Some("mir") => Ok(Dump::Mir),
        Some("mir-graph") => Ok(Dump::MirGraph),
        Some("llvm-ir") => Ok(Dump::LlvmIr),
        _ => Err(format!("unknown stage `{}`; use ast, hir, mir, mir-graph or llvm-ir", name.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &str) -> Result<Command, String> {
        parse(args.split_whitespace().map(OsString::from))
    }

    fn compiled(args: &str) -> Compile {
        match parsed(args) {
            Ok(Command::Compile(compile)) => compile,
            other => panic!("{args}: {other:?}"),
        }
    }

    #[test]
    fn options_can_be_in_any_order() {
        let first = compiled("build a.crust --release --cpu native -o out/a.exe");
        let second = compiled("build -o out/a.exe --cpu=native --release a.crust");
        for compile in [first, second] {
            assert_eq!((compile.action, compile.dump), (Action::Build, None));
            assert_eq!(compile.path, Some("a.crust".into()));
            assert_eq!(compile.request.profile, Profile::Release);
            assert_eq!(compile.request.cpu, "native");
            assert_eq!(compile.request.output, Some("out/a.exe".into()));
        }
    }

    #[test]
    fn defaults() {
        let compile = compiled("run a=b.crust");
        assert_eq!((compile.action, compile.path), (Action::Run, Some("a=b.crust".into())));
        assert_eq!((compile.request.profile, compile.request.output), (Profile::Debug, None));
        assert_eq!((compile.request.cpu.as_str(), compile.request.ignore_restrict), ("x86-64-v3", false));
        assert!(compiled("run a.crust --ignore-restrict").request.ignore_restrict);
        assert!(compiled("build --release").request.debug_info && !compiled("run").request.debug_info);
        assert_eq!(compiled("check --dump mir-graph a.crust").dump, Some(Dump::MirGraph));
    }

    #[test]
    fn each_build_has_its_option() {
        for (args, profile) in [
            ("build", Profile::Debug),
            ("run a.crust --dev", Profile::Dev),
            ("check --release", Profile::Release),
            ("build --dev a.crust --dev", Profile::Dev),
        ] {
            assert_eq!(compiled(args).request.profile, profile, "{args}");
        }
    }

    #[test]
    fn the_path_can_be_left_out() {
        for args in ["build", "run --release", "check --dump=mir"] {
            assert_eq!(compiled(args).path, None);
        }
        assert_eq!(compiled("check ../viewer").path, Some("../viewer".into()));
    }

    #[test]
    fn mistakes() {
        for (args, problem) in [
            ("", "a command is missing"),
            ("build a.crust b.crust", "only one program can be given, but `b.crust` is another"),
            ("build a.crust --cpu", "`--cpu` needs the name of a processor"),
            ("build a.crust -o", "`-o` needs a path"),
            ("build a.crust --cpu=", "`--cpu` needs the name of a processor"),
            ("check a.crust --dump=all", "unknown stage `all`; use ast, hir, mir, mir-graph or llvm-ir"),
            ("build a.crust --release=false", "`--release` takes no value"),
            ("build a.crust --dev=1", "`--dev` takes no value"),
            ("build a.crust --dev --release", "only one of `--dev` and `--release` can be given"),
            ("run --release --cpu native --dev", "only one of `--dev` and `--release` can be given"),
            ("run a.crust --ignore-restrict=no", "`--ignore-restrict` takes no value"),
            ("check a.crust --help=build", "`--help` takes no value"),
            ("explain", "`crust explain` needs an error code, such as E0300"),
        ] {
            assert_eq!(parsed(args).unwrap_err(), problem, "{args}");
        }
    }

    #[test]
    fn help_works_everywhere() {
        for args in ["help", "--help", "-h", "build --help", "run a.crust -h"] {
            assert!(matches!(parsed(args), Ok(Command::Help)), "{args}");
        }
    }
}
