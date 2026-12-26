//! Tests of the lexer.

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
        TokenKind::Int { value, suffix: s } => format!("int {value} {}", suffix(s)).trim_end().to_string(),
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
    assert_eq!(lexed("fn fnord while_ while").kinds, ["`fn`", "name `fnord`", "name `while_`", "`while`"]);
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
    assert_eq!(codes("t.0ä"), [Code::E0001]);
}

#[test]
fn windows_files_lex_cleanly() {
    assert_eq!(codes("\u{feff}fn\r\n\tmain // é\r\n"), []);
}

#[test]
fn tokens_know_when_they_start_a_line() {
    let starts: Vec<_> = lexed("a b\n/* c\n */ d e").tokens.iter().map(|token| token.starts_line).collect();
    assert_eq!(starts, [true, false, true, false]);
}

/// Lexes a single text or character and shows what it stands for.
fn value(source: &str) -> String {
    let lexed = lexed(source);
    assert!(lexed.errors.is_empty(), "{source}: {:?}", lexed.errors);
    assert_eq!(lexed.tokens.len(), 1, "{source}");
    match lexed.tokens[0].kind {
        TokenKind::Char(c) => c.into(),
        TokenKind::Str(text) | TokenKind::CStr(text) => lexed.names.get(text).into(),
        other => panic!("{source}: {other:?}"),
    }
}

#[test]
fn characters_and_text() {
    let valid = r#"'a' '\n' '\u{e9}' 'é' "a\"b" c"x""#;
    assert_eq!(codes(valid), []);
    assert_eq!(
        lexed(valid).kinds,
        ["a character", "a character", "a character", "a character", "text", "text"]
    );
    assert_eq!(codes(r#"'' 'ab' '\q' "\xff" "\u{d800}""#), [Code::E0004; 5]);
}

/// A label looks like a character without its second quote. What comes before and after it decides.
#[test]
fn labels_and_characters() {
    for (source, kinds) in [
        ("'a: loop", &["label `'a`", "`:`", "`loop`"][..]),
        ("'a : loop", &["label `'a`", "`:`", "`loop`"]),
        ("'outer: while c != 'x'", &["label `'outer`", "`:`", "`while`", "name `c`", "`!=`", "a character"]),
        ("break 'a", &["`break`", "label `'a`"]),
        ("break 'a'", &["`break`", "a character"]),
        ("break 'a 'b'", &["`break`", "label `'a`", "a character"]),
        ("break 'a - 1", &["`break`", "label `'a`", "`-`", "a number"]),
        ("break /* a */ 'long_2;", &["`break`", "label `'long_2`", "`;`"]),
        ("continue 'a;", &["`continue`", "label `'a`", "`;`"]),
        ("break '\\n'", &["`break`", "a character"]),
        ("break ' '", &["`break`", "a character"]),
        ("x: 'a', y", &["name `x`", "`:`", "a character", "`,`", "name `y`"]),
        ("'a':", &["a character", "`:`"]),
        ("'é':", &["a character", "`:`"]),
    ] {
        let lexed = lexed(source);
        assert_eq!(lexed.kinds, kinds, "{source}");
        assert_eq!(lexed.errors.len(), 0, "{source}: {:?}", lexed.errors);
    }
    assert_eq!(codes("break 'ab'"), [Code::E0004]);
    assert_eq!(codes("'größe: loop { break 'größe; }"), [Code::E0001]);
}

#[test]
fn escapes() {
    for (source, want) in [
        (r"'\n'", "\n"),
        (r"'\''", "'"),
        (r#"'"'"#, "\""),
        (r"'\u{1F600}'", "😀"),
        (r#""\r\t\0\\\'\"""#, "\r\t\0\\'\""),
        (r#""\x41\x7f|""#, "A\u{7f}|"),
        (r#""\u{0}é\u{10ffff}""#, "\0é\u{10ffff}"),
        (r#"c"a\n""#, "a\n"),
        ("\"\"", ""),
        ("\"it's\"", "it's"),
    ] {
        assert_eq!(value(source), want, "{source}");
    }
}

#[test]
fn invalid_escapes_say_what_is_wrong() {
    for (source, message, help) in [
        (r"'\q'", r"unknown escape `\q`", r"write `\\` for a backslash"),
        (r#""\x4""#, r"`\x` needs two hexadecimal digits", r"write them as in `\x41`"),
        (r#""\xe9""#, r"`\xe9` is too large", r"`\x` goes up to `\x7f`; write `\u{e9}`"),
        (r#""\u00e9""#, r"`\u` needs a hexadecimal number in braces", r"write it as in `\u{e9}`"),
        (r#""\u{}""#, r"`\u` needs a hexadecimal number in braces", r"write it as in `\u{e9}`"),
        (r"'\u{e9'; }", r"`\u` needs a hexadecimal number in braces", r"write it as in `\u{e9}`"),
        (r"'\u{e9';", r"`\u` needs a hexadecimal number in braces", r"write it as in `\u{e9}`"),
        (r"'\u{x}'", r"`\u` needs a hexadecimal number in braces", r"write it as in `\u{e9}`"),
        (
            r#""\u{110000}""#,
            r"`\u{110000}` isn't a character",
            r"characters go up to `\u{10ffff}`, without `d800` to `dfff`",
        ),
        (r#"c"a\0b""#, "text for C can't contain a zero", "C would take it for the end of the text"),
        ("'ab'", "a character literal holds one character, but this has 2", "write text in double quotes"),
        ("''", "a character literal can't be empty", "write empty text as `\"\"`"),
        ("'''", "a quote needs a backslash here", r"write `'\''`"),
    ] {
        let errors = lexed(source).errors;
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        assert_eq!(errors[0].code, Code::E0004, "{source}");
        assert_eq!((&*errors[0].message, errors[0].help.as_deref()), (message, Some(help)), "{source}");
    }
}

/// The error marks the escape, not the whole text.
#[test]
fn an_invalid_escape_is_marked() {
    let lexed = lexed("x \"é\\q-\\w\"");
    let spans: Vec<_> = lexed.errors.iter().map(|error| error.primary.span).collect();
    assert_eq!(spans.iter().map(|span| (span.start, span.end)).collect::<Vec<_>>(), [(5, 7), (8, 10)]);
}

#[test]
fn a_backslash_continues_text_on_the_next_line() {
    for source in ["\"ab\\\r\n   cd\"", "\"ab\\\ncd\"", "\"ab\\\n\t\\\n cd\""] {
        assert_eq!(value(source), "abcd", "{source:?}");
    }
    assert_eq!(value("\"ab \\\n  cd\""), "ab cd");
}

#[test]
fn text_and_characters_that_are_not_closed() {
    let add_double = "add `\"` at the end";
    let add_single = "add `'` at the end";
    let continued = r"a `\` continues the text only at the very end of a line";
    for (source, text, help) in [
        ("\"abc; }\nfn g", "\"abc ; } fn g", add_double),
        (
            "\"C:\\dir\\\");\nx",
            "\"C:\\dir\\\" ) ; x",
            r#"`\"` doesn't end the text; write `\\` for a backslash"#,
        ),
        ("\"ab\\ \ncd", "\"ab\\ cd", continued),
        ("\"\\", "\"\\", continued),
        ("'a;\nx", "'a ; x", add_single),
        ("f('(, 'b')", "f ( '( , 'b' )", add_single),
        ("'outer; x", "'outer ; x", "write text in double quotes"),
        ("'a::b", "'a :: b", add_single),
        ("'1: x", "'1 : x", add_single),
        ("'\nx", "' x", add_single),
        ("'\\", "'\\", add_single),
        (r"c = '\u{e9; }", r"c = '\u{e9 ; }", add_single),
        ("f(c\"abc);\nx", "f ( c\"abc ) ; x", add_double),
    ] {
        let lexed = lexed(source);
        assert_eq!(lexed.text, text, "{source}");
        assert_eq!(lexed.errors.len(), 1, "{source}: {:?}", lexed.errors);
        assert_eq!(lexed.errors[0].code, Code::E0002, "{source}");
        assert_eq!(lexed.errors[0].help.as_deref(), Some(help), "{source}");
    }
}

#[test]
fn ranges_are_not_fractions() {
    assert_eq!(lexed("1..3").text, "1 .. 3");
    assert_eq!(lexed("a..=t.0..2.5").text, "a ..= t . 0 .. 2.5");
}

#[test]
fn text_over_several_lines_is_reported_once() {
    for source in ["\"one\n two\"; x", "\"one, two\r\n three\r\n four \\\" five\"; x", "c\"one\n\n two\"; x"]
    {
        let lexed = lexed(source);
        assert_eq!(lexed.errors.len(), 1, "{source}");
        assert_eq!(lexed.errors[0].message, "a text must end on the line where it starts", "{source}");
        assert_eq!(lexed.kinds[1..], ["`;`", "name `x`"], "{source}");
    }
    // Here only a quote is missing, and the next lines are code.
    for source in ["\"one\nlet x;\ntwo\"", "\"one;\ntwo\"", "\"one\nf(\"two\")", "\"one\nx"] {
        let lexed = lexed(source);
        assert_eq!(lexed.errors[0].message, "this text is never closed", "{source}");
        assert!(lexed.kinds.len() > 1, "{source}");
    }
}

#[test]
fn a_character_with_several_escapes_is_reported_once() {
    for source in [r"'e\u{301}'", r"'a\''", r"'\n\n'", r"'\u{41}\u{42}'"] {
        let errors = lexed(source).errors;
        assert_eq!(errors.len(), 1, "{source}");
        assert_eq!(errors[0].message, "a character literal holds one character, but this has 2", "{source}");
    }
}

#[test]
fn some_texts_cannot_be_names() {
    for text in ["a", "_a", "__", "x2", "shapes", "Self_", "I32"] {
        assert_eq!(name_problem(text), None, "{text}");
        assert_eq!(lexed(text).kinds, [format!("name `{text}`")]);
    }
    for (text, problem) in [
        ("", "names use"),
        ("_", "names use"),
        ("2d", "don't start with a digit"),
        ("a b", "names use"),
        ("a-b", "names use"),
        ("größe", "the letters a to z"),
        ("match", "keyword"),
        ("super", "keyword"),
        ("Self", "keyword"),
        ("i32", "built-in type"),
        ("str", "built-in type"),
    ] {
        assert!(name_problem(text).is_some_and(|found| found.contains(problem)), "{text}");
    }
}

#[test]
fn tokens_can_change_to_the_symbols_of_another_interner() {
    let text = "name 7 7u8 1.5 1.5f32 \"text\" c\"text\" 'c' 'label: fn == §";
    let (mut sources, mut out) = (SourceMap::default(), Diagnostics::default());
    let file = sources.add("a.crust".into(), text.into());
    let (mut own, mut shared, mut wanted) = (Interner::default(), Interner::default(), Interner::default());
    for name in ["other", "f32", "text"] {
        assert_eq!(shared.intern(name), wanted.intern(name));
    }
    let mut tokens = lex(file, &sources, &mut own, &mut out);
    let new = shared.absorb(own);
    tokens.iter_mut().for_each(|token| token.translate(&new));
    assert_eq!(tokens, lex(file, &sources, &mut wanted, &mut out));
}
