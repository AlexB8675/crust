//! Reads `crust.toml`, which says what a project is called and what it needs.

use std::ops::Range;
use std::path::{Path, PathBuf};

use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_source::{FileId, SourceMap, Span};
use crust_syntax::name_problem;
use serde::Deserialize;
use toml::Spanned;

use crate::project::{Unreadable, read};

pub const FILE_NAME: &str = "crust.toml";

/// What is written in a `crust.toml`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    name: Spanned<String>,
    #[serde(default)]
    libraries: Vec<Spanned<String>>,
    #[serde(default)]
    link: Vec<Spanned<String>>,
}

/// A text in a `crust.toml`, and where it is.
#[derive(Clone, Debug)]
pub struct Entry {
    pub text: String,
    pub span: Span,
}

#[derive(Debug)]
pub struct Manifest {
    pub name: Entry,
    /// The folders of the libraries, as they are written.
    pub libraries: Vec<Entry>,
    /// The names and paths of C libraries.
    pub link: Vec<Entry>,
}

/// Adds a `crust.toml` to the source files, and reads what is in it. `None` if that isn't possible, which is reported.
///
/// Its path in messages can depend on the name of the project, so `shown` gets that if it is known.
pub fn add(
    path: &Path,
    shown: impl FnOnce(Option<&str>) -> PathBuf,
    sources: &mut SourceMap,
    out: &mut Diagnostics,
) -> Option<Manifest> {
    let (text, problem) = match read(path) {
        Ok(text) => (text, None),
        Err(Unreadable { text, problem }) => (text, Some(problem)),
    };
    // The positions in a file don't count this mark.
    let text = text.trim_start_matches('\u{feff}').to_string();
    let written = if problem.is_none() { Some(toml::from_str::<Written>(&text)) } else { None };
    let name =
        written.as_ref().and_then(|written| written.as_ref().ok()).map(|written| written.name.get_ref());
    let file = sources.add_from(path.into(), shown(name.map(String::as_str)), text);
    let end = sources.text(file).len();
    let error =
        |span: Range<usize>, message: String| Diagnostic::error(Code::E0210, span_of(file, span), message);
    match written {
        None => {
            let problem = problem.unwrap_or_default();
            out.push(error(end..end, format!("can't read this file: {problem}")));
            None
        }
        Some(Err(problem)) => {
            // Its messages can have several lines.
            let message = problem.message().lines().collect::<Vec<_>>().join("; ");
            out.push(error(problem.span().unwrap_or(0..0), message));
            None
        }
        Some(Ok(Written { name, libraries, link })) => {
            let entry = |text: Spanned<String>| {
                let span = span_of(file, text.span());
                Entry { text: text.into_inner(), span }
            };
            let name = entry(name);
            if let Some(problem) = name_problem(&name.text) {
                let message = format!("`{}` can't be the name of a project", name.text);
                out.push(Diagnostic::error(Code::E0210, name.span, message).help(problem));
            }
            let entries = |all: Vec<Spanned<String>>| all.into_iter().map(entry).collect();
            Some(Manifest { name, libraries: entries(libraries), link: entries(link) })
        }
    }
}

fn span_of(file: FileId, range: Range<usize>) -> Span {
    Span::new(file, range.start as u32, range.end as u32)
}
