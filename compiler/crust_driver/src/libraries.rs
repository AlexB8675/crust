//! Finds the libraries that a program needs, and those that they need.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use crust_diagnostics::{Code, Diagnostic};
use crust_resolve::LibraryId;
use crust_source::{IdVec, Span};

use crate::manifest::{self, Entry};
use crate::pipeline::Session;
use crate::project;

/// A program or a library whose `crust.toml` has been read.
pub struct Package {
    /// The real path of its folder, without links.
    pub folder: PathBuf,
    /// The same folder in messages: relative to that of the program.
    pub shown: PathBuf,
    pub name: Entry,
    /// The libraries that it lists, and where.
    pub uses: Vec<(LibraryId, Span)>,
    pub is_library: bool,
}

/// A C library.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LinkedLibrary {
    /// What the linker gets: a name, or a whole path.
    pub argument: OsString,
    /// Where it is listed.
    pub listed: Span,
}

/// The file of the module at the top of a program, and of a library.
pub const TOP_FILES: [&str; 2] = ["src/main.crust", "src/lib.crust"];

/// A program, or a library that is checked on its own, and everything that it needs.
pub struct Packages {
    /// The program comes first, and each library after the first one that lists it.
    pub all: IdVec<LibraryId, Package>,
    pub linked: Vec<LinkedLibrary>,
    /// The files that have been read.
    pub manifests: Vec<PathBuf>,
}

/// Finds all libraries, beginning with the project in `folder`. Returns `None` if something is wrong, which is
/// reported.
pub fn find(session: &mut Session, folder: &Path) -> Option<Packages> {
    let packages = Packages { all: IdVec::new(), linked: Vec::new(), manifests: Vec::new() };
    let start = project::real_path(folder).unwrap_or_default();
    let (known, names) = (BTreeMap::new(), BTreeMap::new());
    let mut finder = Finder { session, start: &start, packages, known, names, open: Vec::new() };
    finder.package(start.clone(), None);
    let Finder { packages, session, .. } = finder;
    (!session.diagnostics.has_errors()).then_some(packages)
}

struct Finder<'a> {
    session: &'a mut Session,
    /// The real path of the folder where everything starts.
    start: &'a Path,
    packages: Packages,
    /// Every package that was found, by the real path of its folder. `None` if there was an error in it.
    known: BTreeMap<PathBuf, Option<LibraryId>>,
    /// Where each name comes from.
    names: BTreeMap<String, Span>,
    /// The packages on the way to the one being read, with the entry that led to the next one.
    open: Vec<(PathBuf, Entry)>,
}

impl Finder<'_> {
    /// Reads the `crust.toml` in a folder, which exists, and then those of its libraries. `listed` is where another one
    /// lists it.
    fn package(&mut self, folder: PathBuf, listed: Option<&Entry>) -> Option<LibraryId> {
        let path = folder.join(manifest::FILE_NAME);
        self.packages.manifests.push(path.clone());
        let mut shown = PathBuf::new();
        let show = |name: Option<&str>| {
            shown = relative(self.start, &folder).unwrap_or_else(|| {
                let last = folder.file_name().map(PathBuf::from).unwrap_or_default();
                name.map_or(last, PathBuf::from)
            });
            shown.join(manifest::FILE_NAME)
        };
        let Session { sources, diagnostics, .. } = &mut *self.session;
        self.known.insert(folder.clone(), None);
        let manifest = manifest::add(project::read(&path), show, sources, diagnostics)?;
        let name = manifest.name;
        if let Some(first) = self.names.insert(name.text.clone(), name.span) {
            let message = format!("two projects in this program are called `{}`", name.text);
            let error = Diagnostic::error(Code::E0210, name.span, message).label("the second one");
            self.session.diagnostics.push(error.also(first, "the first one"));
        }
        let is_library = self.check_top_files(&folder, &name, listed);

        let package = Package { folder: folder.clone(), shown, name, uses: Vec::new(), is_library };
        let id = self.packages.all.push(package);
        manifest.link.iter().for_each(|entry| self.linked(&folder, entry));
        for entry in manifest.libraries {
            self.open.push((folder.clone(), entry.clone()));
            if let Some(library) = self.library(&folder, &entry)
                && !self.packages.all[id].uses.iter().any(|(known, _)| *known == library)
            {
                self.packages.all[id].uses.push((library, entry.span));
            }
            self.open.pop();
        }
        self.known.insert(folder, Some(id));
        Some(id)
    }

    /// Checks that a project is a program or a library, and that it is a library if another one lists it. Returns
    /// whether it is one.
    fn check_top_files(&mut self, folder: &Path, name: &Entry, listed: Option<&Entry>) -> bool {
        let found = TOP_FILES.map(|file| project::find_name(folder, file));
        let [is_program, is_library] = [0, 1].map(|kind| found[kind].as_deref() == Some(TOP_FILES[kind]));
        // Windows would open this file, but other systems don't.
        let other = found.iter().zip(TOP_FILES).find_map(|(found, file)| Some((found.as_ref()?, file)));
        if let (false, false, Some((other, file))) = (is_program, is_library, other) {
            let message = format!("`{other}` must be called `{file}`");
            let error = Diagnostic::error(Code::E0210, name.span, message);
            self.session.diagnostics.push(error.help("upper and lower case count in the names of files"));
            return false;
        }
        let (at, problem) = match listed {
            _ if is_program && is_library => (
                name.span,
                "has both `src/main.crust` and `src/lib.crust`, so it could be a program or a library",
            ),
            Some(listed) if !is_library => (listed.span, "has no `src/lib.crust`, so it isn't a library"),
            None if !is_library && !is_program => {
                (name.span, "has neither `src/main.crust` nor `src/lib.crust`")
            }
            _ => return is_library,
        };
        let message = format!("the project `{}` {problem}", name.text);
        self.session.diagnostics.push(Diagnostic::error(Code::E0210, at, message));
        is_library
    }

    /// Finds a library that is listed in the `crust.toml` in `folder`.
    fn library(&mut self, folder: &Path, entry: &Entry) -> Option<LibraryId> {
        let path = folder.join(&entry.text);
        let Some(real) = project::real_path(&path).ok().filter(|path| path.is_dir()) else {
            return self.report(entry, format!("there is no folder `{}`", entry.text));
        };
        if let Some(start) = self.open.iter().position(|(open, _)| *open == real) {
            return self.circle(start);
        }
        if let Some(known) = self.known.get(&real) {
            return *known;
        }
        if !real.join(manifest::FILE_NAME).exists() {
            return self.report(entry, format!("there is no `crust.toml` in `{}`", entry.text));
        }
        self.package(real, Some(entry))
    }

    /// Adds a C library.
    fn linked(&mut self, folder: &Path, entry: &Entry) {
        let text = &entry.text;
        let is_name = !text.contains(|c: char| c.is_control() || c == '"');
        let argument = if is_name && text.contains(['/', '\\']) {
            let path = folder.join(text);
            if !path.is_file() {
                self.report(entry, format!("there is no file `{text}`"));
                return;
            }
            let path = project::usual_path(&path);
            std::path::absolute(&path).unwrap_or(path).into_os_string()
        } else if !is_name || text.is_empty() || text.starts_with(['-', '@']) {
            // The linker would read some of these as options.
            let shown = text.replace(char::is_control, " ");
            self.report(entry, format!("`{shown}` can't be the name of a library"));
            return;
        } else {
            text.into()
        };
        if self.packages.linked.iter().all(|known| known.argument != argument) {
            self.packages.linked.push(LinkedLibrary { argument, listed: entry.span });
        }
    }

    /// Reports libraries that use each other in a circle. It starts at this one of the open packages, and the entry of
    /// the last one leads back.
    fn circle(&mut self, start: usize) -> Option<LibraryId> {
        let circle = &self.open[start..];
        let (_, last) = circle.last()?;
        let message = match circle {
            [_] => "this project uses itself",
            _ => "these projects use each other in a circle",
        };
        let mut error = Diagnostic::error(Code::E0210, last.span, message);
        if circle.len() > 1 {
            error = error.label("leads back to the first one");
            for (_, step) in &circle[..circle.len() - 1] {
                error = error.also(step.span, "goes on here");
            }
            error = error.help("move what they share into another library");
        }
        self.session.diagnostics.push(error);
        None
    }

    fn report(&mut self, entry: &Entry, message: String) -> Option<LibraryId> {
        self.session.diagnostics.push(Diagnostic::error(Code::E0210, entry.span, message));
        None
    }
}

/// The path that leads from one folder to another. Both are real paths. `None` if they are on different drives.
fn relative(from: &Path, to: &Path) -> Option<PathBuf> {
    let (from, to): (Vec<Component>, Vec<Component>) =
        (from.components().collect(), to.components().collect());
    let same = from.iter().zip(&to).take_while(|(from, to)| from == to).count();
    if same == 0 {
        return None;
    }
    let up = from[same..].iter().map(|_| Component::ParentDir);
    Some(up.chain(to[same..].iter().copied()).collect())
}
