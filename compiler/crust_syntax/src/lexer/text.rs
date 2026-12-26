//! Text, characters and the escapes in them.

use std::borrow::Cow;

use crust_diagnostics::{Code, Diagnostic};
use crust_source::{Span, Symbol};

use super::{Lexer, is_name_part, starts_name};
use crate::token::TokenKind;

/// What is wrong with an escape, and how to write it.
type Problem = (String, String);

impl<'a> Lexer<'a> {
    /// Reads text in double quotes. It must end on the line where it starts, unless that ends with a `\`.
    pub(super) fn string(&mut self) -> TokenKind {
        let start = self.position;
        self.position += 1;
        let Some(text) = self.quoted_text(start) else {
            return TokenKind::Str(self.text_not_closed(start, start));
        };
        TokenKind::Str(self.names.intern(&text))
    }

    /// Reads `c"text"`, whose `c` is next.
    pub(super) fn c_string(&mut self) -> TokenKind {
        let start = self.position;
        self.position += 2;
        let Some(text) = self.quoted_text(start + 1) else {
            return TokenKind::CStr(self.text_not_closed(start, start + 1));
        };
        if text.contains('\0') {
            let message = "text for C can't contain a zero";
            self.invalid_text(self.span_from(start), message, "C would take it for the end of the text");
        }
        TokenKind::CStr(self.names.intern(&text))
    }

    /// Reads the text after the quote at `quote`, with its other quote. Returns `None` if there is none.
    fn quoted_text(&mut self, quote: usize) -> Option<Cow<'a, str>> {
        if !self.skip_text() {
            return None;
        }
        let content = &self.text[quote + 1..self.position];
        self.position += 1;
        Some(self.unescape(content, quote + 1).0)
    }

    /// Moves to the quote that closes a text, or to the end of the line. Returns whether there is one.
    fn skip_text(&mut self) -> bool {
        loop {
            self.take_while(|c| !matches!(c, '"' | '\\' | '\r' | '\n'));
            match self.peek() {
                Some('"') => return true,
                Some('\\') => {
                    let after = &self.rest()[1..];
                    let escaped = after.chars().next().map_or(0, char::len_utf8);
                    self.position += 1 + line_end(after).unwrap_or(escaped);
                }
                _ => return false,
            }
        }
    }

    /// Reports the text that has its first quote at `quote` and goes on to the end of the line, and returns what
    /// belongs to it. Brackets and punctuation at the end are taken as code, as in `extern "C {`.
    fn text_not_closed(&mut self, start: usize, quote: usize) -> Symbol {
        let content = &self.text[quote + 1..self.position];
        if let Some(length) = length_over_lines(content, self.rest()) {
            let message = "a text must end on the line where it starts";
            let help = r"end the line with a `\` to go on in the next one, and write `\n` for a line break";
            self.out.push(Diagnostic::error(Code::E0002, self.span_from(start), message).help(help));
            self.position += length;
            return self.names.intern(content);
        }
        let backslashes = content.trim_end_matches([' ', '\t']).bytes().rev().take_while(|b| *b == b'\\');
        let is_continued = backslashes.count() % 2 == 1;
        let content = content.trim_end_matches([' ', '\t', '(', ')', '{', '}', ';', ',']);
        self.position = quote + 1 + content.len();
        let help = if is_continued {
            r"a `\` continues the text only at the very end of a line"
        } else if content.ends_with("\\\"") {
            r#"`\"` doesn't end the text; write `\\` for a backslash"#
        } else {
            "add `\"` at the end"
        };
        let span = self.span_from(start);
        self.out.push(Diagnostic::error(Code::E0002, span, "this text is never closed").help(help));
        self.names.intern(content)
    }

    /// Reads a label, if one is next: a quote and a name, without a second quote after it. The label of a loop has a `:`
    /// behind it, and the use of one a `break` or a `continue` before it. Anything else is a character.
    pub(super) fn label(&mut self) -> Option<TokenKind> {
        let text = &self.rest()[1..];
        let after = text.trim_start_matches(is_name_part);
        let next = after.trim_start();
        let is_used = matches!(self.previous, Some(TokenKind::Break | TokenKind::Continue));
        let is_defined = next.starts_with(':') && !next.starts_with("::");
        if !text.starts_with(starts_name) || after.starts_with('\'') || !(is_used || is_defined) {
            return None;
        }
        self.position += 1;
        let name = self.word();
        Some(TokenKind::Label(self.names.intern(name)))
    }

    /// Reads a character in single quotes.
    pub(super) fn character(&mut self) -> TokenKind {
        let start = self.position;
        self.position += 1;
        let line = self.rest();
        let line = &line[..line.find(['\r', '\n']).unwrap_or(line.len())];
        let Some(length) = character_length(line) else { return self.character_not_closed(start, line) };
        let content = &line[..length];
        self.position += length + 1;
        let span = self.span_from(start);
        let (message, help): (&str, _) = match content {
            "" => ("a character literal can't be empty", "write empty text as `\"\"`"),
            "'" => ("a quote needs a backslash here", r"write `'\''`"),
            _ => {
                let (text, is_valid) = self.unescape(content, start + 1);
                let mut chars = text.chars();
                match (chars.next(), chars.count()) {
                    _ if !is_valid => return TokenKind::Error,
                    (Some(only), 0) => return TokenKind::Char(only),
                    (_, others) => {
                        let count = others + 1;
                        let message =
                            format!("a character literal holds one character, but this has {count}");
                        self.invalid_text(span, &message, "write text in double quotes");
                        return TokenKind::Error;
                    }
                }
            }
        };
        self.invalid_text(span, message, help);
        TokenKind::Error
    }

    /// Reports a character without its second quote. `line` is what follows the first one.
    fn character_not_closed(&mut self, start: usize, line: &str) -> TokenKind {
        let first = first_length(line);
        let name = line.find(|c| !is_name_part(c)).unwrap_or(line.len());
        self.position += first.max(name);
        let help = if name > first { "write text in double quotes" } else { "add `'` at the end" };
        let span = self.span_from(start);
        self.out.push(Diagnostic::error(Code::E0002, span, "this character is never closed").help(help));
        TokenKind::Error
    }

    /// Replaces the escapes in `content`, which starts at `offset` in the file. Leaves out those that are invalid,
    /// and returns whether there were none.
    fn unescape(&mut self, content: &'a str, offset: usize) -> (Cow<'a, str>, bool) {
        if !content.contains('\\') {
            return (content.into(), true);
        }
        let (mut out, mut is_valid) = (String::with_capacity(content.len()), true);
        let mut rest = content;
        while let Some(index) = rest.find('\\') {
            out.push_str(&rest[..index]);
            rest = &rest[index..];
            if let Some(length) = line_end(&rest[1..]) {
                rest = rest[1 + length..].trim_start_matches([' ', '\t']);
                continue;
            }
            let (length, result) = escape(rest);
            match result {
                Ok(c) => out.push(c),
                Err((message, help)) => {
                    let start = (offset + content.len() - rest.len()) as u32;
                    let span = Span::new(self.file, start, start + length as u32);
                    self.invalid_text(span, &message, &help);
                    is_valid = false;
                }
            }
            rest = &rest[length..];
        }
        out.push_str(rest);
        (out.into(), is_valid)
    }

    fn invalid_text(&mut self, span: Span, message: &str, help: &str) {
        self.out.push(Diagnostic::error(Code::E0004, span, message).help(help));
    }
}

/// The length of the end of a line, if one is at the start of `text`.
fn line_end(text: &str) -> Option<usize> {
    ["\n", "\r\n"].into_iter().find(|end| text.starts_with(end)).map(str::len)
}

/// Whether a text that isn't closed on its line, with this `start`, was meant to go on over the next lines. Returns
/// how much of them belongs to it. Otherwise, only its quote is missing, and the next lines are code.
///
/// It was if nothing at the end of a line looks like code, up to a line with an odd number of quotes.
fn length_over_lines(start: &str, rest: &str) -> Option<usize> {
    let is_code = |line: &str| line.trim_end().ends_with(['(', ')', '{', '}', ';', ',']);
    if is_code(start) {
        return None;
    }
    let mut length = 0;
    for line in rest.split_inclusive('\n') {
        let mut is_escaped = false;
        let is_quote = |c| {
            let is_quote = c == '"' && !is_escaped;
            is_escaped = c == '\\' && !is_escaped;
            is_quote
        };
        let quotes: Vec<_> = line.match_indices(is_quote).map(|(index, _)| index).collect();
        match quotes[..] {
            [] if is_code(line) => return None,
            [] => length += line.len(),
            [first, ..] => return (quotes.len() % 2 == 1).then_some(length + first + 1),
        }
    }
    None
}

/// Finds the quote that closes a character, in what follows the first quote on its line. Returns how far away it
/// is. The next quote can also belong to something else, as in `f('a, 'b')`.
fn character_length(line: &str) -> Option<usize> {
    if line.starts_with('\'') {
        return Some(usize::from(line.starts_with("''")));
    }
    let mut length = first_length(line);
    loop {
        match line[length..].chars().next()? {
            '\'' => return Some(length),
            '(' | ')' | '{' | '}' | ',' | ';' => return None,
            _ => length += first_length(&line[length..]),
        }
    }
}

/// The length of the character or escape at the start of a line. The `}` of an escape can be missing.
fn first_length(line: &str) -> usize {
    let mut chars = line.chars();
    match (chars.next(), chars.next()) {
        (Some('\\'), Some('u')) if line[2..].starts_with('{') => {
            let is_end = |c: char| !c.is_alphanumeric() && c != '_';
            let end = line[3..].find(is_end).map_or(line.len(), |length| 3 + length);
            end + usize::from(line[end..].starts_with('}'))
        }
        (Some('\\'), escaped) => 1 + escaped.map_or(0, char::len_utf8),
        (first, _) => first.map_or(0, char::len_utf8),
    }
}

/// Reads the escape at the start of `text`. Returns its length, and the character it stands for.
fn escape(text: &str) -> (usize, Result<char, Problem>) {
    let kind = text[1..].chars().next().expect("the text ends in a quote, which can't be escaped");
    let result = match kind {
        'n' => Ok('\n'),
        'r' => Ok('\r'),
        't' => Ok('\t'),
        '0' => Ok('\0'),
        '\\' | '\'' | '"' => Ok(kind),
        'x' => return hexadecimal(text),
        'u' => return unicode(text),
        _ => Err((format!(r"unknown escape `\{kind}`"), r"write `\\` for a backslash".into())),
    };
    (1 + kind.len_utf8(), result)
}

/// Reads an escape such as `\x41`.
fn hexadecimal(text: &str) -> (usize, Result<char, Problem>) {
    let digits = text[2..].bytes().take(2).take_while(u8::is_ascii_hexdigit).count();
    let whole = &text[..2 + digits];
    let result = match u8::from_str_radix(&whole[2..], 16) {
        Ok(value) if digits == 2 && value.is_ascii() => Ok(value.into()),
        Ok(value) if digits == 2 => Err((
            format!("`{whole}` is too large"),
            format!(r"`\x` goes up to `\x7f`; write `\u{{{value:x}}}`"),
        )),
        _ => Err((r"`\x` needs two hexadecimal digits".into(), r"write them as in `\x41`".into())),
    };
    (whole.len(), result)
}

/// Reads an escape such as `\u{1f600}`.
fn unicode(text: &str) -> (usize, Result<char, Problem>) {
    let inside = text[2..].strip_prefix('{').and_then(|rest| rest.split_once('}')).map(|(inside, _)| inside);
    let is_number = |text: &&str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_hexdigit());
    let Some(digits) = inside.filter(is_number) else {
        let length = if text[2..].starts_with("{}") { 4 } else { 2 };
        let message = r"`\u` needs a hexadecimal number in braces";
        return (length, Err((message.into(), r"write it as in `\u{e9}`".into())));
    };
    let whole = &text[..digits.len() + 4];
    let value = u32::from_str_radix(digits, 16).ok().and_then(char::from_u32);
    let problem = || {
        let help = r"characters go up to `\u{10ffff}`, without `d800` to `dfff`";
        (format!("`{whole}` isn't a character"), help.into())
    };
    (whole.len(), value.ok_or_else(problem))
}
