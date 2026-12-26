//! The words and symbols a file is made of.

use crust_source::{IdVec, Interner, Span, Symbol};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    /// Whether this is the first token on its line.
    pub starts_line: bool,
}

impl Token {
    /// Changes the symbols of one interner to those of another, with the result of [`Interner::absorb`].
    pub fn translate(&mut self, new: &IdVec<Symbol, Symbol>) {
        let translate = |symbol: &mut Symbol| *symbol = new[*symbol];
        match &mut self.kind {
            TokenKind::Ident(name)
            | TokenKind::Str(name)
            | TokenKind::CStr(name)
            | TokenKind::Label(name) => translate(name),
            TokenKind::Int { suffix, .. } => suffix.iter_mut().for_each(translate),
            TokenKind::Float { text, suffix } => {
                translate(text);
                suffix.iter_mut().for_each(translate);
            }
            _ => {}
        }
    }
}

macro_rules! token_kinds {
    ($($name:ident $text:literal)*) => {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum TokenKind {
            Ident(Symbol),
            Int { value: u128, suffix: Option<Symbol> },
            /// The text has its underscores removed.
            Float { text: Symbol, suffix: Option<Symbol> },
            Char(char),
            /// Text between double quotes, without the quotes and with its escapes replaced.
            Str(Symbol),
            /// The same for `c"text"`, without the zero byte at its end.
            CStr(Symbol),
            /// The name of a loop, as in `'rows: loop` or `break 'rows`, without the quote.
            Label(Symbol),
            $($name,)*
            /// Something the lexer already reported.
            Error,
            Eof,
        }

        impl TokenKind {
            /// The keyword or symbol that is written exactly like `text`.
            pub(crate) fn fixed(text: &str) -> Option<TokenKind> {
                match text {
                    $($text => Some(TokenKind::$name),)*
                    _ => None,
                }
            }

            /// The text of a word that has a meaning of its own, so nothing can be named like it.
            pub fn keyword(self) -> Option<&'static str> {
                let text = match self {
                    $(TokenKind::$name => $text,)*
                    _ => return None,
                };
                text.starts_with(|c: char| c.is_ascii_alphabetic()).then_some(text)
            }

            /// How error messages refer to this token.
            pub fn describe(&self, names: &Interner) -> String {
                match self {
                    TokenKind::Ident(name) => format!("name `{}`", names.get(*name)),
                    TokenKind::Int { .. } | TokenKind::Float { .. } => "a number".into(),
                    TokenKind::Char(_) => "a character".into(),
                    TokenKind::Str(_) | TokenKind::CStr(_) => "text".into(),
                    TokenKind::Label(name) => format!("label `'{}`", names.get(*name)),
                    $(TokenKind::$name => concat!("`", $text, "`").into(),)*
                    TokenKind::Error => "an invalid token".into(),
                    TokenKind::Eof => "end of file".into(),
                }
            }
        }
    };
}

token_kinds! {
    As "as" Break "break" Const "const" Continue "continue" Dyn "dyn" Else "else" Enum "enum"
    Extern "extern" False "false" Fn "fn" For "for" If "if" Impl "impl" In "in" Let "let" Loop "loop"
    Match "match" Move "move" Mut "mut" Pub "pub" Restrict "restrict" Return "return" SelfValue "self" SelfType "Self"
    Static "static" Struct "struct" Super "super" Trait "trait" True "true" Type "type" Use "use"
    Where "where" While "while" Underscore "_"

    LeftParen "(" RightParen ")" LeftBrace "{" RightBrace "}" LeftBracket "[" RightBracket "]"
    Comma "," Semicolon ";" Colon ":" ColonColon "::" Arrow "->" FatArrow "=>" Dot "." DotDot ".." DotDotEqual "..=" Hash "#" Question "?"

    Plus "+" Minus "-" Star "*" Slash "/" Percent "%"
    And "&" Or "|" Caret "^" Not "!" ShiftLeft "<<" ShiftRight ">>" AndAnd "&&" OrOr "||"
    EqualEqual "==" NotEqual "!=" Less "<" LessEqual "<=" Greater ">" GreaterEqual ">="
    Equal "=" PlusEqual "+=" MinusEqual "-=" StarEqual "*=" SlashEqual "/=" PercentEqual "%="
    AndEqual "&=" OrEqual "|=" CaretEqual "^=" ShiftLeftEqual "<<=" ShiftRightEqual ">>="
}

/// The length of the longest symbol, such as `<<=`.
pub(crate) const LONGEST_SYMBOL: usize = 3;
