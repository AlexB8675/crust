//! Printing an error or a warning together with the source lines it points at.

use std::ops::Range;

use crust_source::{FileId, SourceMap};
use unicode_width::UnicodeWidthChar;

use crate::{Diagnostic, Label};

const TAB: &str = "    ";
/// How many columns of a source line are printed at most. Longer ones are cut around what is marked.
const WIDEST: usize = 160;

/// A label turned into what is printed: its line, and the columns its marker covers, counted from 0.
struct Marker<'a> {
    line: u32,
    columns: Range<usize>,
    symbol: &'a str,
    text: &'a str,
}

/// The part of a source line that is printed.
struct Excerpt {
    line: u32,
    /// The columns of the source line that are visible.
    columns: Range<usize>,
    text: String,
}

/// Renders one error or warning as text that ends in a newline. Every file that it has labels in gets a section with
/// the marked lines, the one with the primary label first.
pub fn render(diagnostic: &Diagnostic, sources: &SourceMap) -> String {
    let primary = &diagnostic.primary;
    let mut sections = vec![(primary, vec![marker(primary, "^", sources)])];
    for label in &diagnostic.secondary {
        let marker = marker(label, "-", sources);
        match sections.iter_mut().find(|(first, _)| first.span.file == label.span.file) {
            Some((_, markers)) => markers.push(marker),
            None => sections.push((label, vec![marker])),
        }
    }
    let last_line = sections.iter().flat_map(|(_, markers)| markers).map(|marker| marker.line).max();
    let gutter = last_line.unwrap_or(1).to_string().len();
    let empty = " ".repeat(gutter);

    let code = diagnostic.code;
    let mut out = format!("{}[{}]: {}\n", code.severity().name(), code.as_str(), diagnostic.message);
    for (index, (first, markers)) in sections.into_iter().enumerate() {
        let file = first.span.file;
        let path = sources.display_path(file);
        let arrow = if index == 0 { "-->" } else { ":::" };
        if index > 0 {
            out += &format!("{empty} |\n");
        }
        if sources.text(file).is_empty() {
            out += &format!("{empty}{arrow} {path}\n");
            continue;
        }
        let at = sources.location(file, first.span.start);
        out += &format!("{empty}{arrow} {path}:{}:{}\n{empty} |\n", at.line, at.column);
        lines(markers, file, sources, gutter, &mut out);
    }
    if let Some(help) = &diagnostic.help {
        out += &format!("{empty} |\n{empty} = help: {help}\n");
    }
    out
}

/// Prints the lines of a file that have markers, with the markers below them.
fn lines(mut markers: Vec<Marker>, file: FileId, sources: &SourceMap, gutter: usize, out: &mut String) {
    markers.sort_by_key(|marker| (marker.line, marker.columns.start));
    let empty = " ".repeat(gutter);
    let mut printed: Option<Excerpt> = None;
    for marker in markers {
        let is_visible = |excerpt: &Excerpt| {
            excerpt.line == marker.line && excerpt.columns.contains(&marker.columns.start)
        };
        let excerpt = match printed.take().filter(is_visible) {
            Some(excerpt) => excerpt,
            None => {
                let excerpt = excerpt(&marker, sources.line_text(file, marker.line));
                *out += format!("{:>gutter$} | {}", marker.line, excerpt.text).trim_end();
                *out += "\n";
                excerpt
            }
        };
        // A cut line starts with a `…`, which takes one column.
        let shift = usize::from(excerpt.columns.start > 0);
        let start = marker.columns.start - excerpt.columns.start + shift;
        let width = marker.columns.end.min(excerpt.columns.end).saturating_sub(marker.columns.start).max(1);
        let row = format!("{empty} | {}{} {}", " ".repeat(start), marker.symbol.repeat(width), marker.text);
        *out += row.trim_end();
        *out += "\n";
        printed = Some(excerpt);
    }
}

/// Works out where a label's marker goes. A span over several lines is marked on its first line,
/// and an empty one still gets a single marker.
fn marker<'a>(label: &'a Label, symbol: &'a str, sources: &SourceMap) -> Marker<'a> {
    let span = label.span;
    let at = sources.location(span.file, span.start);
    let line = sources.line_text(span.file, at.line);
    let offset = line.char_indices().nth(at.column as usize - 1).map_or(line.len(), |(offset, _)| offset);
    let (before, after) = line.split_at(offset);
    let marked = &after[..after.floor_char_boundary((span.end - span.start) as usize)];
    let start = printed_width(before);
    Marker { line: at.line, columns: start..start + printed_width(marked), symbol, text: &label.text }
}

/// Chooses the part of a line to print, so that the start of the marker is in it.
fn excerpt(marker: &Marker, line: &str) -> Excerpt {
    let width = printed_width(line);
    if width <= WIDEST {
        return Excerpt { line: marker.line, columns: 0..usize::MAX, text: line.replace('\t', TAB) };
    }
    let wanted_start = marker.columns.start.saturating_sub(WIDEST / 2);
    let mut columns = wanted_start..wanted_start;
    let mut text = String::new();
    let mut column = 0;
    for c in line.chars() {
        let end = column + char_width(c);
        if end > wanted_start + WIDEST {
            text.push('…');
            break;
        }
        if column >= wanted_start {
            if text.is_empty() {
                columns.start = column;
            }
            columns.end = end;
            if c == '\t' { text += TAB } else { text.push(c) }
        }
        column = end;
    }
    if columns.start > 0 {
        text.insert(0, '…');
    }
    // The end of the line can be marked too.
    columns.end += usize::from(columns.end == width);
    Excerpt { line: marker.line, columns, text }
}

/// How many columns `text` takes when printed, with tabs replaced by [`TAB`].
fn printed_width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

/// Terminals show Chinese, Japanese and Korean characters and most emoji two columns wide, and put accents that
/// are characters of their own on top of the one before.
fn char_width(c: char) -> usize {
    if c == '\t' { TAB.len() } else { c.width().unwrap_or(1) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Code;
    use crust_source::Span;

    /// The span of the `nth` (from 0) occurrence of `needle`.
    fn find(sources: &SourceMap, file: FileId, needle: &str, nth: usize) -> Span {
        let start = sources.text(file).match_indices(needle).nth(nth).unwrap().0 as u32;
        Span::new(file, start, start + needle.len() as u32)
    }

    fn file(text: &str) -> (SourceMap, FileId) {
        let mut sources = SourceMap::default();
        let file = sources.add("src\\main.crust".into(), text.into());
        (sources, file)
    }

    #[test]
    fn renders_primary_secondary_and_help() {
        let (sources, file) = file("\n\n\n\n\n\n    let copy = text;\n\n    print(text);\n");
        let diagnostic =
            Diagnostic::error(Code::E0307, find(&sources, file, "text", 1), "`text` can't be changed")
                .label("changed here")
                .also(find(&sources, file, "text", 0), "defined here")
                .help("write `let mut text`");
        assert_eq!(
            render(&diagnostic, &sources),
            "\
error[E0307]: `text` can't be changed
 --> src/main.crust:9:11
  |
7 |     let copy = text;
  |                ---- defined here
9 |     print(text);
  |           ^^^^ changed here
  |
  = help: write `let mut text`
"
        );
    }

    #[test]
    fn labels_in_several_files() {
        let (mut sources, main) = file("use a::f;\nfn f() { }\n");
        let a = sources.add("../lib\\a.crust".into(), format!("{}pub fn f() {{ }}", "\n".repeat(99)));
        let empty = sources.add("src/b.crust".into(), "".into());
        let error = Diagnostic::error(Code::E0201, find(&sources, main, "f", 2), "`f` is defined twice")
            .label("again")
            .also(find(&sources, a, "f", 0), "in the other file")
            .also(find(&sources, main, "f", 0), "first")
            .also(Span::new(empty, 0, 0), "nowhere")
            .help("rename it");
        assert_eq!(
            render(&error, &sources),
            "\
error[E0201]: `f` is defined twice
   --> src/main.crust:2:4
    |
  1 | use a::f;
    |        - first
  2 | fn f() { }
    |    ^ again
    |
   ::: ../lib/a.crust:100:5
    |
100 | pub fn f() { }
    |     - in the other file
    |
   ::: src/b.crust
    |
    = help: rename it
"
        );
        let error = Diagnostic::error(Code::E0200, Span::new(empty, 0, 0), "nothing here").label("unused");
        assert_eq!(render(&error, &sources), "error[E0200]: nothing here\n --> src/b.crust\n");
    }

    #[test]
    fn warnings_say_what_they_are() {
        let (sources, file) = file("x\n");
        let warning = Diagnostic::warning(Code::W0001, find(&sources, file, "x", 0), "never reached");
        assert!(render(&warning, &sources).starts_with("warning[W0001]: never reached\n"));
    }

    #[test]
    fn tabs_do_not_shift_the_marker() {
        let (sources, file) = file("\tx = 1;\r\n");
        let diagnostic = Diagnostic::error(Code::E0200, find(&sources, file, "x", 0), "unknown name `x`");
        assert_eq!(
            render(&diagnostic, &sources),
            "error[E0200]: unknown name `x`\n --> src/main.crust:1:2\n  |\n1 |     x = 1;\n  |     ^\n"
        );
    }

    #[test]
    fn wide_characters_take_two_columns() {
        let (sources, file) = file("/* 日本語 é e\u{301} 🦀 */ x 界y\n");
        let error = |needle| Diagnostic::error(Code::E0200, find(&sources, file, needle, 0), "m");
        let markers = |needle| render(&error(needle), &sources).lines().last().unwrap().to_string();
        assert_eq!(markers("x"), format!("  | {}^", " ".repeat(20)));
        assert_eq!(markers("界y"), format!("  | {}^^^", " ".repeat(22)));
    }

    #[test]
    fn long_lines_are_cut_around_the_marker() {
        let (sources, file) =
            file(&format!("{}first {}last{}\n", "a ".repeat(500), "b ".repeat(500), " c".repeat(500)));
        let (first, last) = (find(&sources, file, "first", 0), find(&sources, file, "last", 0));
        let text = render(&Diagnostic::error(Code::E0200, last, "m").also(first, "here"), &sources);
        let lines: Vec<&str> = text.lines().skip(3).collect();
        assert_eq!(lines.len(), 4, "the line is shown once for each place:\n{text}");
        for (source, marker, word) in [(lines[0], lines[1], "first"), (lines[2], lines[3], "last")] {
            let column = |text: &str, pattern: &str| text[..text.find(pattern).unwrap()].chars().count();
            assert!(source.starts_with("1 | …") && source.ends_with('…'), "{source}");
            assert!(source.chars().count() < 170);
            assert_eq!(column(source, word), column(marker, if word == "last" { "^^^^" } else { "-----" }));
        }
    }

    #[test]
    fn a_long_marker_ends_where_the_line_is_cut() {
        let (sources, file) = file(&"x".repeat(100_000));
        let text = render(&Diagnostic::error(Code::E0200, Span::new(file, 0, 100_000), "m"), &sources);
        let lines: Vec<&str> = text.lines().skip(3).collect();
        assert!(lines[0].ends_with("x…") && lines[0].len() < 200);
        assert_eq!(lines[1].matches('^').count(), lines[0].matches('x').count());
    }

    #[test]
    fn line_numbers_are_aligned_to_the_widest() {
        let (sources, file) = file(&format!("{}first\n\nlast\n", "\n".repeat(8)));
        let diagnostic = Diagnostic::error(Code::E0201, find(&sources, file, "last", 0), "m")
            .also(find(&sources, file, "first", 0), "here");
        assert_eq!(
            render(&diagnostic, &sources),
            "error[E0201]: m\n  --> src/main.crust:11:1\n   |\n 9 | first\n   | ----- here\n11 | last\n   | ^^^^\n"
        );
    }

    #[test]
    fn a_span_over_several_lines_is_marked_to_the_end_of_its_first() {
        let (sources, file) = file("a (b\nc)\n");
        let diagnostic = Diagnostic::error(Code::E0102, Span::new(file, 2, 7), "m");
        assert!(render(&diagnostic, &sources).ends_with("1 | a (b\n  |   ^^\n"));
    }

    #[test]
    fn the_end_of_the_file_can_be_marked() {
        let (sources, file) = file("ab");
        let diagnostic = Diagnostic::error(Code::E0100, Span::new(file, 2, 2), "m");
        assert!(render(&diagnostic, &sources).ends_with("1 | ab\n  |   ^\n"));
    }
}
