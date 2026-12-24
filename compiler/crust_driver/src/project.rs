//! Finds the files of a program and the modules that they are.
//!
//! See `docs/compiler/projects.md`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::{fs, io};

use crust_diagnostics::{Code, Diagnostic};
use crust_resolve::{LibraryId, ModuleId, ModuleTree};
use crust_source::{FileId, IdVec, SourceMap, Span, display_path};
use crust_syntax::name_problem;

use crate::libraries::{self, LinkedLibrary, Package, Packages, TOP_FILES};
use crate::manifest;
use crate::pipeline::{BuildError, Session, tool};

/// A program, or a library that is checked on its own, with all its files, which have been read but not parsed.
pub struct Project {
    /// The name of the program that is built, without `.exe`.
    pub name: OsString,
    /// Where built programs go, each in a folder for its profile.
    pub build: PathBuf,
    pub tree: ModuleTree,
    /// The file of each module, if it has one that can be parsed. `tree` also has the files that can't be read.
    pub files: IdVec<ModuleId, Option<FileId>>,
    /// Where every file is that was read. The paths in messages are different ones.
    pub paths: Vec<PathBuf>,
    pub is_library: bool,
    pub linked: Vec<LinkedLibrary>,
}

impl Project {
    /// A program that is a single file.
    pub fn single_file(file: FileId, sources: &SourceMap) -> Self {
        let path = sources.path(file);
        Self {
            name: path.file_stem().unwrap_or_default().into(),
            build: path.with_file_name("build"),
            tree: ModuleTree::single_file(file),
            files: IdVec::from_iter([Some(file)]),
            paths: vec![path.into()],
            is_library: false,
            linked: Vec::new(),
        }
    }

    /// The file where the program starts.
    pub fn main_file(&self) -> FileId {
        let root = self.tree.libraries[LibraryId::PROGRAM].root;
        self.tree.modules[root].file.expect("the module at the top has a file")
    }
}

/// Finds the program or library at a path, and reads all its files. The path is that of a file, or of the folder of a
/// project. Without one, it is the project that the current folder is in.
///
/// If only some of its files can't be read, that is reported, and the others can still be checked.
pub fn open(session: &mut Session, path: Option<&Path>) -> Result<Project, BuildError> {
    let folder = match path {
        None => nearest_project().ok_or_else(|| {
            tool("there is no `crust.toml` here or in a folder above; name a file or the folder of a project")
        })?,
        Some(path) if path.file_name().is_some_and(|name| name == manifest::FILE_NAME) => {
            path.parent().unwrap_or(Path::new("")).into()
        }
        Some(path) if path.is_dir() => path.into(),
        Some(path) => {
            let unreadable =
                |error: Unreadable| tool(format!("can't read `{}`: {}", display_path(path), error.problem));
            let file = session.sources.add(path.into(), read(path).map_err(unreadable)?);
            return Ok(Project::single_file(file, &session.sources));
        }
    };
    if !folder.join(manifest::FILE_NAME).is_file() {
        return Err(tool(format!("there is no `crust.toml` in `{}`", display_path(&folder))));
    }

    let Packages { all, linked, manifests } = libraries::find(session, &folder).ok_or(BuildError::Program)?;
    let (tree, files) = (ModuleTree::default(), IdVec::new());
    let mut loader = Loader { session, package: &all[LibraryId::PROGRAM], tree, files, paths: manifests };
    all.iter().for_each(|package| loader.library(package));
    let Loader { mut tree, files, paths, .. } = loader;
    for (id, package) in all.iter_enumerated() {
        tree.libraries[id].uses.clone_from(&package.uses);
    }
    let Package { name, is_library, .. } = &all[LibraryId::PROGRAM];
    let (name, build) = (name.text.clone().into(), folder.join("build"));
    Ok(Project { name, build, tree, files, paths, is_library: *is_library, linked })
}

/// The way up to the nearest folder with a `crust.toml`.
fn nearest_project() -> Option<PathBuf> {
    let current = std::env::current_dir().ok()?;
    let mut folders = current.ancestors();
    let up = folders.position(|folder| folder.join(manifest::FILE_NAME).is_file())?;
    Some(std::iter::repeat_n("..", up).collect())
}

/// Follows links and `..`. An empty path stands for the current folder.
pub fn real_path(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(if path.as_os_str().is_empty() { Path::new(".") } else { path })
}

/// Why a source file can't be used.
pub struct Unreadable {
    pub problem: String,
    /// What is in the file before the problem.
    pub text: String,
}

pub fn read(path: &Path) -> Result<String, Unreadable> {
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
    let real = real_path(folder).map_err(unreadable)?;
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

/// Reads the files of a program and its libraries, and builds the tree of their modules.
struct Loader<'a> {
    session: &'a mut Session,
    /// The program or library whose files are being read.
    package: &'a Package,
    tree: ModuleTree,
    files: IdVec<ModuleId, Option<FileId>>,
    paths: Vec<PathBuf>,
}

impl<'a> Loader<'a> {
    /// Adds a program or a library.
    fn library(&mut self, package: &'a Package) {
        self.package = package;
        let main = Path::new(TOP_FILES[usize::from(package.is_library)]);
        let (file, is_readable) = self.read(main);
        let library = self.tree.add_library(self.session.names.intern(&package.name.text), Some(file));
        self.files.push(is_readable.then_some(file));
        let sources = main.parent().expect("it is in a folder");
        match find_modules(&package.folder.join(sources), &mut Vec::new()) {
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
    /// Reads a file, given by its path in the package. If that isn't possible, this reports it, and adds the file
    /// with what is in it before the problem.
    fn read(&mut self, path: &Path) -> (FileId, bool) {
        self.paths.push(self.package.folder.join(path));
        let shown = self.package.shown.join(path);
        match read(&self.package.folder.join(path)) {
            Ok(text) => (self.session.sources.add(shown, text), true),
            Err(Unreadable { problem, text }) => {
                let file = self.session.sources.add(shown, text);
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
        let file = self.session.sources.add(self.package.shown.join(path), String::new());
        let mut error = Diagnostic::error(Code::E0209, Span::new(file, 0, 0), message);
        error.help = help.map(String::from);
        self.session.diagnostics.push(error);
    }
}
