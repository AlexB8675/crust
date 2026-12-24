//! The text of every source file, and where each line starts.

use std::path::{Path, PathBuf};

use crate::{FileId, IdVec};

/// A position as people count it: both numbers start at 1, and columns count characters.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Location {
    pub line: u32,
    pub column: u32,
}

struct SourceFile {
    path: PathBuf,
    real_path: PathBuf,
    text: String,
    /// The offset at which each line starts. The first is always 0.
    line_starts: Vec<u32>,
}

/// A path as it is printed: with `/` between folders on every system.
pub fn display_path(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

#[derive(Default)]
pub struct SourceMap {
    files: IdVec<FileId, SourceFile>,
}

impl SourceMap {
    /// Adds a file. A byte-order mark at the start of `text` is dropped.
    ///
    /// Offsets are 32-bit, so `text` must be smaller than 4 GB.
    pub fn add(&mut self, path: PathBuf, text: String) -> FileId {
        self.add_from(path.clone(), path, text)
    }

    /// Adds a file that messages call by another path than the one where it is.
    pub fn add_from(&mut self, real_path: PathBuf, path: PathBuf, mut text: String) -> FileId {
        if text.starts_with('\u{feff}') {
            text.drain(..'\u{feff}'.len_utf8());
        }
        assert!(u32::try_from(text.len()).is_ok(), "source files must be smaller than 4 GB");
        let after_newline = text.match_indices('\n').map(|(offset, _)| offset as u32 + 1);
        let line_starts = std::iter::once(0).chain(after_newline).collect();
        self.files.push(SourceFile { path, real_path, text, line_starts })
    }

    pub fn text(&self, file: FileId) -> &str {
        &self.files[file].text
    }

    pub fn path(&self, file: FileId) -> &Path {
        &self.files[file].path
    }

    /// The path as it appears in messages, which is the same on every system.
    pub fn display_path(&self, file: FileId) -> String {
        display_path(self.path(file))
    }

    /// Where the file is.
    pub fn real_path(&self, file: FileId) -> &Path {
        &self.files[file].real_path
    }

    /// Where all files are.
    pub fn real_paths(&self) -> impl Iterator<Item = &Path> {
        self.files.iter().map(|file| &*file.real_path)
    }

    /// The line of a byte offset, counted from 1 and found by binary search.
    pub fn line(&self, file: FileId, offset: u32) -> u32 {
        self.files[file].line_starts.partition_point(|&start| start <= offset) as u32
    }

    /// The line and column of a byte offset. The time that this takes grows with the length of the line.
    pub fn location(&self, file: FileId, offset: u32) -> Location {
        let source = &self.files[file];
        let line = self.line(file, offset);
        let before = &source.text[source.line_starts[line as usize - 1] as usize..offset as usize];
        Location { line, column: before.chars().count() as u32 + 1 }
    }

    /// The text of a line, counted from 1, without its line ending.
    pub fn line_text(&self, file: FileId, line: u32) -> &str {
        let source = &self.files[file];
        let start = source.line_starts[line as usize - 1] as usize;
        let end = source.line_starts.get(line as usize).map_or(source.text.len(), |&next| next as usize);
        source.text[start..end].trim_end_matches(['\r', '\n'])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_counts_characters_and_ignores_carriage_returns() {
        let mut sources = SourceMap::default();
        let file = sources.add("a.crust".into(), "\u{feff}ab\r\n\té x".into());
        assert_eq!(sources.location(file, 0), Location { line: 1, column: 1 });
        let x = sources.text(file).find('x').unwrap() as u32;
        assert_eq!(sources.location(file, x), Location { line: 2, column: 4 });
        assert_eq!((sources.line(file, x), sources.line(file, 3)), (2, 1));
        assert_eq!(sources.line_text(file, 1), "ab");
    }

    #[test]
    fn the_end_of_a_file_has_a_location() {
        let mut sources = SourceMap::default();
        let empty = sources.add("empty.crust".into(), String::new());
        assert_eq!(sources.location(empty, 0), Location { line: 1, column: 1 });
        assert_eq!(sources.line_text(empty, 1), "");
        let file = sources.add("b.crust".into(), "ab\n".into());
        assert_eq!(sources.location(file, 3), Location { line: 2, column: 1 });
        assert_eq!(sources.line_text(file, 2), "");
    }
}
