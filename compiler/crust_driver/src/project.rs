//! Finds the files of a program and the modules that they are.
//!
//! See `docs/compiler/projects.md`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::{fs, io};

use crust_diagnostics::{Code, Diagnostic};
use crust_resolve::{LibraryId, ModuleId, ModuleTree};
use crust_source::{FileId, IdVec, SourceMap, Span};
use crust_syntax::name_problem;

use crate::pipeline::Session;

/// A program with all its files, which have been read but not parsed.
pub struct Project {
    /// The folder that the paths of its files start from. Empty for a single file.
    pub root: PathBuf,
    /// The name of the program that is built, without `.exe`.
    pub name: OsString,
    /// Where built programs go, each in a folder for its profile.
    pub build: PathBuf,
    pub tree: ModuleTree,
    /// The file of each module, if it has one that can be parsed. `tree` also has the files that can't be read.
    pub files: IdVec<ModuleId, Option<FileId>>,
}

impl Project {
    /// A program that is a single file.
    pub fn single_file(file: FileId, sources: &SourceMap) -> Self {
        let path = sources.path(file);
        Self {
            root: PathBuf::new(),
            name: path.file_stem().unwrap_or_default().into(),
            build: path.with_file_name("build"),
            tree: ModuleTree::single_file(file),
            files: IdVec::from_iter([Some(file)]),
        }
    }

    /// The file where the program starts.
    pub fn main_file(&self) -> FileId {
        let root = self.tree.libraries[LibraryId::PROGRAM].root;
        self.tree.modules[root].file.expect("the module at the top has a file")
    }
}

/// Finds the program at a path, which is a file or the folder of a project, and reads all its files. The error says
/// why there is none. Problems with single files of a project go to the session.
pub fn open(session: &mut Session, path: &Path) -> Result<Project, String> {
    if !path.is_dir() {
        let text =
            read(path).map_err(|error| format!("can't read `{}`: {}", path.display(), error.problem))?;
        let file = session.sources.add(path.into(), text);
        return Ok(Project::single_file(file, &session.sources));
    }
    let main = Path::new(SOURCES).join("main.crust");
    if !path.join(&main).exists() {
        return Err(format!("there is no program in `{}`: it has no `src/main.crust`", path.display()));
    }
    let name = fs::canonicalize(path).ok().and_then(|path| path.file_name().map(OsString::from));
    let name = name.unwrap_or_else(|| "program".into());
    let mut loader = Loader { session, root: path, tree: ModuleTree::default(), files: IdVec::new() };
    loader.library(&name.to_string_lossy(), &main);
    let Loader { tree, files, .. } = loader;
    Ok(Project { root: path.into(), name, build: path.join("build"), tree, files })
}

/// Why a source file can't be used.
struct Unreadable {
    problem: String,
    /// What is in the file before the problem.
    text: String,
}

fn read(path: &Path) -> Result<String, Unreadable> {
    let unreadable = |problem| Unreadable { problem, text: String::new() };
    let bytes = fs::read(path).map_err(|error| unreadable(error.to_string()))?;
    if u32::try_from(bytes.len()).is_err() {
        return Err(unreadable("source files must be smaller than 4 GB".into()));
    }
    String::from_utf8(bytes).map_err(|error| {
        let valid = error.utf8_error().valid_up_to();
        let mut bytes = error.into_bytes();
        bytes.truncate(valid);
        let text = String::from_utf8(bytes).unwrap_or_default();
        let line = text.matches('\n').count() + 1;
        Unreadable { problem: format!("line {line} is not UTF-8 text"), text }
    })
}

/// The folder in a project with everything that is compiled.
const SOURCES: &str = "src";

/// The names in a folder that stand for modules, sorted.
type Entries = BTreeMap<OsString, Entry>;

/// What a name in a folder stands for: the file `shapes.crust`, the folder `shapes`, or both.
#[derive(Default)]
struct Entry {
    has_file: bool,
    /// What is in the folder. `None` if there is none, or no module in it.
    inside: Option<Result<Entries, String>>,
}

/// Finds everything in a folder that is a module. Whether the names are right doesn't matter here.
///
/// `parents` are the real paths of the folders on the way here.
fn find_modules(folder: &Path, parents: &mut Vec<PathBuf>) -> Result<Entries, String> {
    let unreadable = |error: io::Error| format!("can't read this folder: {error}");
    let real = fs::canonicalize(folder).map_err(unreadable)?;
    if parents.iter().any(|parent| parent.starts_with(&real)) {
        return Err("this link leads back to a folder that it is in".into());
    }
    parents.push(real);
    let mut found = Entries::new();
    for entry in fs::read_dir(folder).map_err(unreadable)? {
        let (path, name) = entry.map(|entry| (entry.path(), entry.file_name())).map_err(unreadable)?;
        // Other programs keep things in such files and folders.
        if name.as_encoded_bytes().starts_with(b".") {
            continue;
        }
        if path.is_dir() {
            let inside = find_modules(&path, parents);
            if !matches!(&inside, Ok(inside) if inside.is_empty()) {
                found.entry(name).or_default().inside = Some(inside);
            }
        } else if path.extension().is_some_and(|extension| extension == "crust") {
            found.entry(path.file_stem().unwrap_or_default().into()).or_default().has_file = true;
        }
    }
    parents.pop();
    Ok(found)
}

/// Reads the files of a project and builds the tree of its modules.
struct Loader<'a> {
    session: &'a mut Session,
    root: &'a Path,
    tree: ModuleTree,
    files: IdVec<ModuleId, Option<FileId>>,
}

impl Loader<'_> {
    /// Adds a program or a library. `main` is the file of the module at its top.
    fn library(&mut self, name: &str, main: &Path) {
        let (file, is_readable) = self.read(main);
        let library = self.tree.add_library(self.session.names.intern(name), Some(file));
        self.files.push(is_readable.then_some(file));
        let sources = main.parent().expect("it is in a folder");
        match find_modules(&self.root.join(sources), &mut Vec::new()) {
            Ok(mut entries) => {
                if let Some(entry) = main.file_stem().and_then(|name| entries.get_mut(name)) {
                    entry.has_file = false;
                }
                self.modules(self.tree.libraries[library].root, sources, entries);
            }
            Err(problem) => self.report(sources, problem, None),
        }
    }

    /// Adds the modules in a folder, and those below them.
    fn modules(&mut self, parent: ModuleId, folder: &Path, entries: Entries) {
        for (name, Entry { has_file, inside }) in entries {
            if !has_file && inside.is_none() {
                continue;
            }
            let inner = folder.join(&name);
            let mut path = inner.clone().into_os_string();
            path.push(if has_file { ".crust" } else { "" });
            let path = PathBuf::from(path);
            let Some(text) = name.to_str() else {
                let shown = name.display();
                self.report(
                    &path,
                    format!("`{shown}` can't be the name of a module"),
                    Some("it is not Unicode text"),
                );
                continue;
            };
            if let Some(problem) = name_problem(text) {
                self.report(&path, format!("`{text}` can't be the name of a module"), Some(problem));
            }
            // What is in a module with a wrong name is checked too.
            let (file, is_readable) = if has_file {
                let (file, is_readable) = self.read(&path);
                (Some(file), is_readable)
            } else {
                (None, false)
            };
            let module = self.tree.add_module(parent, self.session.names.intern(text), file);
            self.files.push(file.filter(|_| is_readable));
            match inside {
                Some(Ok(entries)) => self.modules(module, &inner, entries),
                Some(Err(problem)) => self.report(&inner, problem, None),
                None => {}
            }
        }
    }
    /// Reads a file, given by its path in the project. If that isn't possible, this reports it, and adds the file
    /// with what is in it before the problem.
    fn read(&mut self, path: &Path) -> (FileId, bool) {
        match read(&self.root.join(path)) {
            Ok(text) => (self.session.sources.add(path.into(), text), true),
            Err(Unreadable { problem, text }) => {
                let file = self.session.sources.add(path.into(), text);
                let end = self.session.sources.text(file).len() as u32;
                let message = format!("can't read this file: {problem}");
                let error = Diagnostic::error(Code::E0209, Span::new(file, end, end), message);
                self.session.diagnostics.push(error);
                (file, false)
            }
        }
    }

    /// Reports a file or a folder as a whole.
    fn report(&mut self, path: &Path, message: String, help: Option<&str>) {
        // Errors are about files, so it counts as one without text.
        let file = self.session.sources.add(path.into(), String::new());
        let mut error = Diagnostic::error(Code::E0209, Span::new(file, 0, 0), message);
        error.help = help.map(String::from);
        self.session.diagnostics.push(error);
    }
}
