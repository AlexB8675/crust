//! Printing an error together with the source lines it points at.

use crust_source::SourceMap;

use crate::{Diagnostic, Label};

const TAB: &str = "    ";

/// A label turned into what is printed: its line, and where its marker starts and ends.
struct Marker<'a> {
    line: u32,
    start: usize,
    width: usize,
    symbol: &'a str,
    text: &'a str,
}

/// Renders one error as text that ends in a newline.
///
/// Every label must be in the same file as the primary one.
pub fn render(diagnostic: &Diagnostic, sources: &SourceMap) -> String {
    let primary = &diagnostic.primary;
    let mut markers = vec![marker(primary, "^", sources)];
    markers.extend(diagnostic.secondary.iter().map(|label| marker(label, "-", sources)));
    markers.sort_by_key(|marker| (marker.line, marker.start));

    let file = primary.span.file;
    let at = sources.location(file, primary.span.start);
    let path = sources.path(file).display().to_string().replace('\\', "/");
    let gutter = markers.last().map_or(1, |last| last.line.to_string().len());
    let empty = " ".repeat(gutter);

    let mut out = format!("error[{}]: {}\n", diagnostic.code.as_str(), diagnostic.message);
    out += &format!("{empty}--> {path}:{}:{}\n{empty} |\n", at.line, at.column);
    let mut printed_line = 0;
    for marker in markers {
        if marker.line != printed_line {
            printed_line = marker.line;
            let source = sources.line_text(file, marker.line).replace('\t', TAB);
            out += format!("{:>gutter$} | {source}", marker.line).trim_end();
            out += "\n";
        }
        let row = format!(
            "{empty} | {}{} {}",
            " ".repeat(marker.start),
            marker.symbol.repeat(marker.width),
            marker.text
        );
        out += row.trim_end();
        out += "\n";
    }
    if let Some(help) = &diagnostic.help {
        out += &format!("{empty} |\n{empty} = help: {help}\n");
    }
    out
}

/// Works out where a label's marker goes. A span over several lines is marked on its first line,
/// and an empty one still gets a single marker.
fn marker<'a>(label: &'a Label, symbol: &'a str, sources: &SourceMap) -> Marker<'a> {
    let span = label.span;
    let at = sources.location(span.file, span.start);
    let line = sources.line_text(span.file, at.line);
    let from_label: String = line.chars().skip(at.column as usize - 1).collect();
    let before = &line[..line.len() - from_label.len()];
    let marked = &from_label[..from_label.floor_char_boundary((span.end - span.start) as usize)];
    Marker {
        line: at.line,
        start: printed_width(before),
        width: printed_width(marked).max(1),
        symbol,
        text: &label.text,
    }
}

/// How many columns `text` takes when printed, with tabs replaced by [`TAB`].
fn printed_width(text: &str) -> usize {
    text.chars().map(|c| if c == '\t' { TAB.len() } else { 1 }).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Code;
    use crust_source::{FileId, Span};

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
    fn tabs_do_not_shift_the_marker() {
        let (sources, file) = file("\tx = 1;\r\n");
        let diagnostic = Diagnostic::error(Code::E0200, find(&sources, file, "x", 0), "unknown name `x`");
        assert_eq!(
            render(&diagnostic, &sources),
            "error[E0200]: unknown name `x`\n --> src/main.crust:1:2\n  |\n1 |     x = 1;\n  |     ^\n"
        );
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
