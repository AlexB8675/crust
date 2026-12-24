//! Finds the files of a program and the modules that they are.
//!
//! See `docs/compiler/projects.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::{fs, io};

use crust_diagnostics::{Code, Diagnostic};
use crust_resolve::{LibraryId, ModuleId, ModuleTree};
use crust_source::{FileId, IdVec, SourceMap, Span, display_path, parallel};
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
        Some(path) if path.file_name().is_some_and(|name| name.eq_ignore_ascii_case(manifest::FILE_NAME)) => {
            path.parent().unwrap_or(Path::new("")).into()
        }
        Some(path) if path.is_dir() => path.into(),
        Some(path) => {
            let unreadable =
                |error: Unreadable| tool(format!("can't read `{}`: {}", display_path(path), error.problem));
            let text = read(path).map_err(unreadable)?;
            let file = session.sources.add_from(usual_path(path), path.into(), text);
            return Ok(Project::single_file(file, &session.sources));
        }
    };
    if !folder.join(manifest::FILE_NAME).is_file() {
        let shown = match display_path(&folder) {
            shown if shown.is_empty() => "the current folder".into(),
            shown => format!("`{shown}`"),
        };
        return Err(tool(format!("there is no `crust.toml` in {shown}")));
    }

    let Packages { all, linked } = libraries::find(session, &folder).ok_or(BuildError::Program)?;
    let modules = read_modules(&all);
    let (tree, files) = (ModuleTree::default(), IdVec::new());
    let mut loader = Loader { session, package: &all[LibraryId::PROGRAM], tree, files };
    all.iter().zip(modules).for_each(|(package, modules)| loader.library(package, modules));
    let Loader { mut tree, files, .. } = loader;
    for (id, package) in all.iter_enumerated() {
        tree.libraries[id].uses.clone_from(&package.uses);
    }
    let Package { name, is_library, .. } = &all[LibraryId::PROGRAM];
    let (name, build) = (name.text.clone().into(), folder.join("build"));
    Ok(Project { name, build, tree, files, is_library: *is_library, linked })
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

/// The path as other programs need it. A real path starts with `\\?\` on Windows, which few of them know.
pub fn usual_path(path: &Path) -> PathBuf {
    let text = path.as_os_str().to_str().unwrap_or_default();
    match (text.strip_prefix(r"\\?\UNC\"), text.strip_prefix(r"\\?\")) {
        (Some(rest), _) => format!(r"\\{rest}").into(),
        (None, Some(rest)) => rest.into(),
        (None, None) => path.into(),
    }
}

/// Finds a file by its path in a folder. Returns the path as the system has it, where the case of letters can be
/// different.
pub fn find_name(folder: &Path, file: &str) -> Option<String> {
    let mut found = String::new();
    for wanted in file.split('/') {
        let entries = fs::read_dir(folder.join(&found)).ok()?.flatten();
        let names = entries.filter_map(|entry| entry.file_name().into_string().ok());
        let similar: Vec<String> = names.filter(|name| name.eq_ignore_ascii_case(wanted)).collect();
        let name = similar.iter().find(|name| *name == wanted).or(similar.first())?;
        let separator = if found.is_empty() { "" } else { "/" };
        found = found + separator + name;
    }
    Some(found)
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

/// The folder in a package with everything that is compiled.
const SOURCES: &str = "src";

/// The names in a folder that stand for modules, sorted.
type Entries = BTreeMap<OsString, Entry>;

/// What a name in a folder stands for: the file `shapes.crust`, the folder `shapes`, or both.
#[derive(Default)]
struct Entry {
    /// The text of the file, which is empty until all files are read.
    file: Option<Result<String, Unreadable>>,
    /// What is in the folder. `None` if there is none, or no module in it.
    inside: Option<Result<Entries, String>>,
}

/// How long it takes to open a file, as the number of bytes that are parsed in this time.
const OPENING: usize = 10_000;

/// Finds the modules of all packages, and reads their files. The error says why a folder can't be read.
fn read_modules(packages: &IdVec<LibraryId, Package>) -> Vec<Result<Entries, String>> {
    let folders = || packages.iter().map(|package| package.folder.join(SOURCES));
    let mut all: Vec<_> = folders().map(|folder| Search::modules(&folder)).collect();
    let mut files = Vec::new();
    for (entries, folder) in all.iter_mut().zip(folders()) {
        entries.iter_mut().for_each(|entries| collect_files(entries, &folder, &mut files));
    }
    parallel::map(files, |_| OPENING, |(path, file)| *file = read(&path));
    all
}

/// Collects all files in a folder and those below it, with their paths.
fn collect_files<'a>(
    entries: &'a mut Entries,
    folder: &Path,
    files: &mut Vec<(PathBuf, &'a mut Result<String, Unreadable>)>,
) {
    for (name, entry) in entries {
        let inner = folder.join(name);
        if let Some(Ok(entries)) = &mut entry.inside {
            collect_files(entries, &inner, files);
        }
        let file = entry.file.iter_mut().filter(|file| file.is_ok());
        files.extend(file.map(|file| (source_file(&inner), file)));
    }
}

/// The path of a module's file, from that of the folder with the modules inside it.
fn source_file(folder: &Path) -> PathBuf {
    let mut path = folder.as_os_str().to_owned();
    path.push(".crust");
    path.into()
}

/// A search for modules in the `src` folder of one package.
struct Search {
    /// The real path of this folder.
    top: PathBuf,
    /// The real paths of all folders so far.
    seen: BTreeSet<PathBuf>,
}

impl Search {
    /// Finds everything in a folder that is a module. Whether the names are right doesn't matter here.
    fn modules(folder: &Path) -> Result<Entries, String> {
        let top = real_path(folder).map_err(unreadable_folder)?;
        Self { top: top.clone(), seen: BTreeSet::new() }.folder(top)
    }

    /// `folder` is a real path.
    fn folder(&mut self, folder: PathBuf) -> Result<Entries, String> {
        // Links could lead in circles otherwise, or give more modules than anybody can count.
        if !self.seen.insert(folder.clone()) {
            return Err(ALREADY_THERE.into());
        }
        let mut found = Entries::new();
        for entry in fs::read_dir(&folder).map_err(unreadable_folder)? {
            let entry = entry.map_err(unreadable_folder)?;
            let (path, name) = (entry.path(), entry.file_name());
            // Other programs keep things in such files and folders.
            if name.as_encoded_bytes().starts_with(b".") {
                continue;
            }
            // The type is known from listing the folder, except for what a link leads to.
            let ty = entry.file_type().ok().filter(|ty| !ty.is_symlink());
            if ty.map_or_else(|| path.is_dir(), |ty| ty.is_dir()) {
                let inside = if ty.is_some() { self.folder(path) } else { self.link(&path) };
                if !matches!(&inside, Ok(inside) if inside.is_empty()) {
                    found.entry(name).or_default().inside = Some(inside);
                }
                continue;
            }
            let extension = path.extension().unwrap_or_default();
            if extension.eq_ignore_ascii_case("crust") {
                let file = if extension == "crust" {
                    Ok(String::new())
                } else {
                    let problem =
                        format!("the end of `{}` must be `.crust`, in small letters", name.display());
                    Err(Unreadable { problem, text: String::new() })
                };
                found.entry(path.file_stem().unwrap_or_default().into()).or_default().file = Some(file);
            }
        }
        Ok(found)
    }

    /// Finds the modules in the folder that a link leads to.
    fn link(&mut self, path: &Path) -> Result<Entries, String> {
        let folder = real_path(path).map_err(unreadable_folder)?;
        // The mistake is the link, even if it is found before the folder.
        if folder.starts_with(&self.top) || self.top.starts_with(&folder) {
            return Err(ALREADY_THERE.into());
        }
        self.folder(folder)
    }
}

const ALREADY_THERE: &str = "what is in this folder is already a part of the project";

fn unreadable_folder(error: io::Error) -> String {
    format!("can't read this folder: {error}")
}

/// Reads the files of a program and its libraries, and builds the tree of their modules.
struct Loader<'a> {
    session: &'a mut Session,
    /// The program or library whose files are being read.
    package: &'a Package,
    tree: ModuleTree,
    files: IdVec<ModuleId, Option<FileId>>,
}

impl<'a> Loader<'a> {
    /// Adds a program or a library.
    fn library(&mut self, package: &'a Package, modules: Result<Entries, String>) {
        self.package = package;
        let main = Path::new(TOP_FILES[usize::from(package.is_library)]);
        let sources = Path::new(SOURCES);
        let (mut entries, problem) = match modules {
            Ok(entries) => (entries, None),
            Err(problem) => (Entries::new(), Some(problem)),
        };
        let entry = main.file_stem().and_then(|name| entries.get_mut(name));
        let text =
            entry.and_then(|entry| entry.file.take()).unwrap_or_else(|| read(&package.folder.join(main)));
        let (file, is_readable) = self.add(main, text);
        let library = self.tree.add_library(self.session.names.intern(&package.name.text), Some(file));
        self.files.push(is_readable.then_some(file));
        self.modules(self.tree.libraries[library].root, sources, entries);
        problem.into_iter().for_each(|problem| self.report(sources, problem, None));
    }

    /// Adds the modules in a folder, and those below them.
    fn modules(&mut self, parent: ModuleId, folder: &Path, entries: Entries) {
        for (name, Entry { file, inside }) in entries {
            if file.is_none() && inside.is_none() {
                continue;
            }
            let inner = folder.join(&name);
            let path = if file.is_some() { source_file(&inner) } else { inner.clone() };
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
            let added = file.map(|text| self.add(&path, text));
            let file = added.map(|(file, _)| file);
            let module = self.tree.add_module(parent, self.session.names.intern(text), file);
            self.files.push(added.and_then(|(file, is_readable)| is_readable.then_some(file)));
            match inside {
                Some(Ok(entries)) => self.modules(module, &inner, entries),
                Some(Err(problem)) => self.report(&inner, problem, None),
                None => {}
            }
        }
    }
    /// Adds a file, given by its path in the package. If it can't be read, this reports it, and the file has the text
    /// before the problem. Returns whether it can be read.
    fn add(&mut self, path: &Path, text: Result<String, Unreadable>) -> (FileId, bool) {
        let (real, shown) = self.paths(path);
        match text {
            Ok(text) => (self.session.sources.add_from(real, shown, text), true),
            Err(Unreadable { problem, text }) => {
                let file = self.session.sources.add_from(real, shown, text);
                let end = self.session.sources.text(file).len() as u32;
                let message = format!("can't read this file: {problem}");
                let error = Diagnostic::error(Code::E0209, Span::new(file, end, end), message);
                self.session.diagnostics.push(error);
                (file, false)
            }
        }
    }

    /// Where a file of the package is, and its path in messages.
    fn paths(&self, path: &Path) -> (PathBuf, PathBuf) {
        (usual_path(&self.package.folder.join(path)), self.package.shown.join(path))
    }

    /// Reports a file or a folder as a whole.
    fn report(&mut self, path: &Path, message: String, help: Option<&str>) {
        // Errors are about files, so it counts as one without text.
        let (real, shown) = self.paths(path);
        let file = self.session.sources.add_from(real, shown, String::new());
        let mut error = Diagnostic::error(Code::E0209, Span::new(file, 0, 0), message);
        error.help = help.map(String::from);
        self.session.diagnostics.push(error);
    }
}
