//! Splits the text of a file into tokens, in one pass.

use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_source::{FileId, Interner, SourceMap, Span, Symbol};
use rustc_hash::FxHashSet;

use crate::primitive::primitive;
use crate::token::{LONGEST_SYMBOL, Token, TokenKind};

/// Turns a file into tokens. The last one is always [`TokenKind::Eof`].
pub fn lex(file: FileId, sources: &SourceMap, names: &mut Interner, out: &mut Diagnostics) -> Vec<Token> {
    let (text, reported) = (sources.text(file), FxHashSet::default());
    let mut lexer = Lexer { text, position: 0, after_dot: false, file, names, reported, out };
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
        lexer.after_dot = kind == TokenKind::Dot;
        if kind == TokenKind::Eof {
            return tokens;
        }
    }
}

struct Lexer<'a> {
    text: &'a str,
    /// The offset of the next character to read.
    position: usize,
    /// Whether the last token was a `.`.
    after_dot: bool,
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
        if first.is_ascii_digit() && self.after_dot {
            // `t.0.1` has two fields, not the number 0.1.
            let field = self.take_while(is_name_part);
            TokenKind::Ident(self.names.intern(field))
        } else if first.is_ascii_digit() {
            self.number()
        } else if starts_name(first) {
            self.name()
        } else if first == '"' {
            self.string()
        } else {
            self.symbol().unwrap_or_else(|| self.unknown())
        }
    }

    fn name(&mut self) -> TokenKind {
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
        TokenKind::fixed(name).unwrap_or_else(|| TokenKind::Ident(self.names.intern(name)))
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

    /// Reads text in double quotes, which must end on the same line. If it doesn't, brackets and punctuation
    /// at the end of the line are taken as code, as in `extern "C {`.
    fn string(&mut self) -> TokenKind {
        let start = self.position;
        self.position += 1;
        let content = self.take_while(|c| c != '"' && c != '\r' && c != '\n');
        if self.peek() == Some('"') {
            self.position += 1;
            return TokenKind::Str(self.names.intern(content));
        }
        let content = content.trim_end_matches([' ', '\t', '(', ')', '{', '}', ';', ',']);
        self.position = start + 1 + content.len();
        self.out.push(
            Diagnostic::error(Code::E0002, self.span_from(start), "this text is never closed")
                .help("add `\"` at the end"),
        );
        TokenKind::Str(self.names.intern(content))
    }

    fn number(&mut self) -> TokenKind {
        let start = self.position;
        let base = match self.rest().get(..2) {
            Some("0x") => 16,
            Some("0o") => 8,
            Some("0b") => 2,
            _ => 10,
        };
        if base != 10 {
            self.position += 2;
        }
        let digits_start = self.position;
        self.take_while(|c| c == '_' || c.is_digit(base));
        let is_float = base == 10 && self.fraction_and_exponent();
        let digits = self.text[digits_start..self.position].replace('_', "");
        let suffix = self.take_while(is_name_part);

        if digits.is_empty() {
            return self.invalid_number(start, "this number has no digits", None);
        }
        if let Some(digit) = suffix.chars().next().filter(char::is_ascii_digit) {
            return self.invalid_number(start, &format!("`{digit}` isn't a digit in base {base}"), None);
        }
        if base == 10 && suffix.trim_end_matches('_').eq_ignore_ascii_case("e") {
            return self.invalid_number(start, "the exponent has no digits", None);
        }
        let ty = primitive(suffix).filter(|ty| ty.is_float() || ty.is_integer());
        if !suffix.is_empty() && ty.is_none() {
            let help = "a suffix is the name of a number type, such as `u8` or `f64`";
            return self.invalid_number(start, &format!("unknown number suffix `{suffix}`"), Some(help));
        }
        if is_float && ty.is_some_and(|ty| ty.is_integer()) {
            let message = format!("`{suffix}` can't hold a number with a fraction or exponent");
            return self.invalid_number(start, &message, Some("use `f32` or `f64`"));
        }
        if base != 10 && ty.is_some_and(|ty| ty.is_float()) {
            let message = format!("`{suffix}` needs a decimal number");
            return self.invalid_number(start, &message, None);
        }

        let suffix = ty.map(|_| self.names.intern(suffix));
        if is_float {
            return TokenKind::Float { text: self.names.intern(&digits), suffix };
        }
        match u128::from_str_radix(&digits, base) {
            Ok(value) => TokenKind::Int { value, suffix },
            Err(_) => self.invalid_number(start, "this number is too large for any type", None),
        }
    }

    /// Reads `.25` and `e-3` after the first digits. Returns whether there was either.
    fn fraction_and_exponent(&mut self) -> bool {
        let start = self.position;
        let is_digit = |c: char| c == '_' || c.is_ascii_digit();
        let digit_at = |text: &str, index| text.as_bytes().get(index).is_some_and(u8::is_ascii_digit);
        if self.rest().starts_with('.') && digit_at(self.rest(), 1) {
            self.position += 1;
            self.take_while(is_digit);
        }
        if self.rest().starts_with(['e', 'E']) {
            let sign = usize::from(self.rest()[1..].starts_with(['+', '-']));
            if digit_at(self.rest(), 1 + sign) {
                self.position += 1 + sign;
                self.take_while(is_digit);
            }
        }
        self.position > start
    }

    fn invalid_number(&mut self, start: usize, message: &str, help: Option<&str>) -> TokenKind {
        let mut diagnostic = Diagnostic::error(Code::E0003, self.span_from(start), message);
        diagnostic.help = help.map(String::from);
        self.out.push(diagnostic);
        TokenKind::Error
    }

    /// Reads a run of characters that mean nothing in Crust, and reports them once.
    fn unknown(&mut self) -> TokenKind {
        let start = self.position;
        let run = self.take_while(|c| {
            let is_known = c.is_whitespace() || starts_name(c) || c.is_ascii_digit() || c == '"';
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
        '–' | '—' | '−' => Some('-'),
        '×' => Some('*'),
        '÷' => Some('/'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crust_diagnostics::{Code, Diagnostic};
    use crust_source::Symbol;

    struct Lexed {
        /// Each token as `describe` shows it, without the end of the file.
        kinds: Vec<String>,
        /// The source text of every token, joined by spaces.
        text: String,
        tokens: Vec<Token>,
        errors: Vec<Diagnostic>,
        names: Interner,
    }

    fn lexed(source: &str) -> Lexed {
        let (mut sources, mut names, mut out) =
            (SourceMap::default(), Interner::default(), Diagnostics::default());
        let file = sources.add("test.crust".into(), source.into());
        let mut tokens = lex(file, &sources, &mut names, &mut out);
        assert_eq!(tokens.pop().unwrap().kind, TokenKind::Eof);
        let text = |token: &Token| &sources.text(file)[token.span.start as usize..token.span.end as usize];
        Lexed {
            kinds: tokens.iter().map(|token| token.kind.describe(&names)).collect(),
            text: tokens.iter().map(text).collect::<Vec<_>>().join(" "),
            errors: out.into_sorted(),
            tokens,
            names,
        }
    }

    fn codes(source: &str) -> Vec<Code> {
        lexed(source).errors.iter().map(|error| error.code).collect()
    }

    /// Lexes a single number and shows its value and suffix.
    fn number(source: &str) -> String {
        let lexed = lexed(source);
        assert!(lexed.errors.is_empty(), "{source}: {:?}", lexed.errors);
        assert_eq!(lexed.tokens.len(), 1, "{source}");
        let suffix = |suffix: Option<Symbol>| suffix.map_or("", |suffix| lexed.names.get(suffix)).to_string();
        match lexed.tokens[0].kind {
            TokenKind::Int { value, suffix: s } => {
                format!("int {value} {}", suffix(s)).trim_end().to_string()
            }
            TokenKind::Float { text, suffix: s } => {
                format!("float {} {}", lexed.names.get(text), suffix(s)).trim_end().to_string()
            }
            other => panic!("{source}: {other:?}"),
        }
    }

    #[test]
    fn text_that_is_not_closed_ends_before_the_punctuation() {
        assert_eq!(lexed("extern \"C {\n").text, "extern \"C {");
        assert_eq!(lexed("f(\"a, b);").text, "f ( \"a, b ) ;");
        assert_eq!(codes("extern \"C {\n f(\"a);"), [Code::E0002, Code::E0002]);
        assert_eq!(lexed("\"").text, "\"");
    }

    /// These count as digits in Unicode, but neither numbers nor names can start with them.
    #[test]
    fn foreign_digits_are_unknown_characters() {
        assert_eq!(lexed("²").errors[0].message, "unknown character `²`");
        assert_eq!(lexed("a ٣½ b").kinds, ["name `a`", "an invalid token", "name `b`"]);
        assert_eq!(codes("x² 2²"), [Code::E0001, Code::E0003]);
    }

    #[test]
    fn a_foreign_name_is_reported_once() {
        assert_eq!(codes("größe + größe + höhe + größe"), [Code::E0001, Code::E0001]);
    }

    #[test]
    fn an_exponent_needs_digits() {
        for source in ["2e", "2E", "1.5e+", "2e_"] {
            let errors = lexed(source).errors;
            assert_eq!(errors[0].message, "the exponent has no digits", "{source}");
        }
    }

    #[test]
    fn numbers() {
        for (source, want) in [
            ("0", "int 0"),
            ("1_000", "int 1000"),
            ("0xffu8", "int 255 u8"),
            ("0xFF_ff", "int 65535"),
            ("0b101", "int 5"),
            ("0o17", "int 15"),
            ("1f32", "int 1 f32"),
            ("1_u8", "int 1 u8"),
            ("1.5f32", "float 1.5 f32"),
            ("1_0.2_5", "float 10.25"),
            ("2e10", "float 2e10"),
            ("2.5E-3f64", "float 2.5E-3 f64"),
            ("340282366920938463463374607431768211455", "int 340282366920938463463374607431768211455"),
        ] {
            assert_eq!(number(source), want);
        }
    }

    #[test]
    fn a_dot_without_a_digit_is_not_part_of_the_number() {
        assert_eq!(lexed("1.abs").kinds, ["a number", "`.`", "name `abs`"]);
    }

    #[test]
    fn numbers_after_a_dot_are_names_of_fields() {
        assert_eq!(lexed("t.0.1").kinds, ["name `t`", "`.`", "name `0`", "`.`", "name `1`"]);
        assert_eq!(lexed("t. 0x1f.5").kinds, ["name `t`", "`.`", "name `0x1f`", "`.`", "name `5`"]);
        assert_eq!(lexed("1.5").kinds, ["a number"]);
        assert_eq!(codes("t.0.1.99999999999999999999999999999999999999999999"), []);
    }

    #[test]
    fn invalid_numbers_report_once_and_continue() {
        assert_eq!(codes("0x; 0b12; 1abc; 1u99; 1.5i32; 5; 1f32"), [Code::E0003; 5]);
        assert_eq!(codes("340282366920938463463374607431768211456"), [Code::E0003]);
        assert_eq!(lexed("0b12;").kinds, ["an invalid token", "`;`"]);
    }

    #[test]
    fn longest_operator_wins() {
        assert_eq!(lexed("a<<=b>>c<=d").text, "a <<= b >> c <= d");
        assert_eq!(lexed("a&&b&c|=d->e").text, "a && b & c |= d -> e");
    }

    #[test]
    fn keywords_are_not_names() {
        assert_eq!(
            lexed("fn fnord while_ while").kinds,
            ["`fn`", "name `fnord`", "name `while_`", "`while`"]
        );
    }

    #[test]
    fn nested_comments() {
        let lexed = lexed("a /* x /* y */ z */ b // c");
        assert_eq!((lexed.text.as_str(), lexed.errors.len()), ("a b", 0));
    }

    #[test]
    fn unterminated_comment_points_at_its_start() {
        let lexed = lexed("a /* b");
        assert_eq!(lexed.kinds, ["name `a`"]);
        assert_eq!((lexed.errors[0].code, lexed.errors[0].primary.span.start), (Code::E0002, 2));
    }

    #[test]
    fn text_ends_on_its_own_line() {
        assert_eq!(lexed("\"C\" {").kinds, ["text", "`{`"]);
        let broken = lexed("\"C {\n}");
        assert_eq!(broken.kinds, ["text", "`{`", "`}`"]);
        assert_eq!(broken.errors[0].code, Code::E0002);
    }

    #[test]
    fn unknown_characters_report_once_per_run() {
        let lexed = lexed("a §§§ b");
        assert_eq!(lexed.kinds, ["name `a`", "an invalid token", "name `b`"]);
        assert_eq!(lexed.errors.len(), 1);
        assert_eq!(lexed.errors[0].code, Code::E0001);
    }

    #[test]
    fn characters_from_documents_suggest_the_real_one() {
        assert_eq!(lexed("a – b").errors[0].help.as_deref(), Some("did you mean `-`?"));
        assert_eq!(lexed("“C”").errors[0].help.as_deref(), Some("did you mean `\"`?"));
    }

    #[test]
    fn a_name_with_a_foreign_letter_is_still_one_name() {
        let lexed = lexed("naïve");
        assert_eq!(lexed.kinds, ["name `naïve`"]);
        assert_eq!(lexed.errors.len(), 1);
    }

    #[test]
    fn windows_files_lex_cleanly() {
        assert_eq!(codes("\u{feff}fn\r\n\tmain // é\r\n"), []);
    }

    #[test]
    fn tokens_know_when_they_start_a_line() {
        let starts: Vec<_> =
            lexed("a b\n/* c\n */ d e").tokens.iter().map(|token| token.starts_line).collect();
        assert_eq!(starts, [true, false, true, false]);
    }
}
