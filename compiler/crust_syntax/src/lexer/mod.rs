//! Splits the text of a file into tokens, in one pass.

mod numbers;
#[cfg(test)]
mod tests;
mod text;

use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_source::{FileId, Interner, SourceMap, Span, Symbol};
use rustc_hash::FxHashSet;

use crate::primitive;
use crate::token::{LONGEST_SYMBOL, Token, TokenKind};

/// Turns a file into tokens. The last one is always [`TokenKind::Eof`].
pub fn lex(file: FileId, sources: &SourceMap, names: &mut Interner, out: &mut Diagnostics) -> Vec<Token> {
    let (text, reported) = (sources.text(file), FxHashSet::default());
    let mut lexer = Lexer { text, position: 0, previous: None, file, names, reported, out };
    let mut tokens = Vec::with_capacity(lexer.text.len() / 4);
    loop {
        let crossed_line = lexer.skip_blanks();
        let start = lexer.position;
        let kind = lexer.token();
        debug_assert!(lexer.position > start || kind == TokenKind::Eof, "the lexer is stuck at byte {start}");
        tokens.push(Token {
            kind,
            span: lexer.span_from(start),
            starts_line: crossed_line || tokens.is_empty(),
        });
        lexer.previous = Some(kind);
        if kind == TokenKind::Eof {
            return tokens;
        }
    }
}

struct Lexer<'a> {
    text: &'a str,
    /// The offset of the next character to read.
    position: usize,
    /// The last token.
    previous: Option<TokenKind>,
    file: FileId,
    names: &'a mut Interner,
    /// Names with foreign letters that have been reported. Each one gets a single error.
    reported: FxHashSet<Symbol>,
    out: &'a mut Diagnostics,
}

impl<'a> Lexer<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.position..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    /// Moves past every character that satisfies `accept`, and returns them.
    fn take_while(&mut self, accept: impl Fn(char) -> bool) -> &'a str {
        let rest = self.rest();
        let length = rest.find(|c| !accept(c)).unwrap_or(rest.len());
        self.position += length;
        &rest[..length]
    }

    fn span_from(&self, start: usize) -> Span {
        Span::new(self.file, start as u32, self.position as u32)
    }

    /// Skips spaces and comments. Returns whether that crossed the end of a line.
    fn skip_blanks(&mut self) -> bool {
        let start = self.position;
        loop {
            self.take_while(char::is_whitespace);
            if self.rest().starts_with("//") {
                self.take_while(|c| c != '\n');
            } else if self.rest().starts_with("/*") {
                self.block_comment();
            } else {
                return self.text[start..self.position].contains('\n');
            }
        }
    }

    fn block_comment(&mut self) {
        let start = self.position;
        let mut depth = 0;
        while let Some(offset) = self.rest().find(['/', '*']) {
            self.position += offset;
            if self.rest().starts_with("/*") {
                depth += 1;
                self.position += 2;
            } else if self.rest().starts_with("*/") {
                depth -= 1;
                self.position += 2;
                if depth == 0 {
                    return;
                }
            } else {
                self.position += 1;
            }
        }
        self.position = self.text.len();
        let opening = Span::new(self.file, start as u32, start as u32 + 2);
        self.out.push(
            Diagnostic::error(Code::E0002, opening, "this comment is never closed")
                .label("starts here")
                .help("add `*/`; comments can be nested, so each `/*` needs its own"),
        );
    }

    fn token(&mut self) -> TokenKind {
        let Some(first) = self.peek() else { return TokenKind::Eof };
        if self.rest().starts_with("c\"") {
            self.c_string()
        } else if starts_name(first) || (first.is_ascii_digit() && self.previous == Some(TokenKind::Dot)) {
            // `t.0.1` has two fields, not the number 0.1.
            self.name()
        } else if first.is_ascii_digit() {
            self.number()
        } else if first == '"' {
            self.string()
        } else if first == '\'' {
            self.label().unwrap_or_else(|| self.character())
        } else {
            self.symbol().unwrap_or_else(|| self.unknown())
        }
    }

    fn name(&mut self) -> TokenKind {
        let name = self.word();
        TokenKind::fixed(name).unwrap_or_else(|| TokenKind::Ident(self.names.intern(name)))
    }

    /// Reads the letters and digits of a name or a keyword.
    fn word(&mut self) -> &'a str {
        let start = self.position;
        let name = self.take_while(is_name_part);
        if let Some(foreign) = name.find(|c: char| !c.is_ascii())
            && self.reported.insert(self.names.intern(name))
        {
            let letter = name[foreign..].chars().next().unwrap_or_default();
            let at = (start + foreign) as u32;
            let span = Span::new(self.file, at, at + letter.len_utf8() as u32);
            self.out.push(
                Diagnostic::error(Code::E0001, span, format!("a name can't contain `{letter}`"))
                    .help("names use the letters a to z, digits and `_`"),
            );
        }
        name
    }

    /// Reads the longest symbol at this position.
    fn symbol(&mut self) -> Option<TokenKind> {
        let rest = self.rest();
        let (length, kind) = (1..=LONGEST_SYMBOL)
            .rev()
            .find_map(|length| Some((length, TokenKind::fixed(rest.get(..length)?)?)))?;
        self.position += length;
        Some(kind)
    }

    /// Reads a run of characters that mean nothing in Crust, and reports them once.
    fn unknown(&mut self) -> TokenKind {
        let start = self.position;
        let run = self.take_while(|c| {
            let is_known =
                c.is_whitespace() || starts_name(c) || c.is_ascii_digit() || matches!(c, '"' | '\'');
            !is_known && TokenKind::fixed(c.encode_utf8(&mut [0; 4])).is_none()
        });
        let noun = if run.chars().count() == 1 { "character" } else { "characters" };
        let mut diagnostic =
            Diagnostic::error(Code::E0001, self.span_from(start), format!("unknown {noun} `{run}`"));
        diagnostic.help = lookalike(run).map(|real| format!("did you mean `{real}`?"));
        self.out.push(diagnostic);
        TokenKind::Error
    }
}

/// Why nothing in a program can have a name like `text`. `None` if that is possible.
pub fn name_problem(text: &str) -> Option<&'static str> {
    let is_word = text.chars().all(|c| c == '_' || c.is_ascii_alphanumeric());
    if !is_word || text == "_" || !text.starts_with(starts_name) {
        Some("names use the letters a to z, digits and `_`, and don't start with a digit")
    } else if TokenKind::fixed(text).is_some() {
        Some("it is a keyword")
    } else if primitive(text).is_some() {
        Some("it is a built-in type")
    } else {
        None
    }
}

fn starts_name(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn is_name_part(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// The character that was probably meant, for those that word processors put in its place.
fn lookalike(run: &str) -> Option<char> {
    match run.chars().next()? {
        '“' | '”' | '„' | '«' | '»' => Some('"'),
        '‘' | '’' => Some('\''),
        '–' | '—' | '−' => Some('-'),
        '×' => Some('*'),
        '÷' => Some('/'),
        _ => None,
    }
}
