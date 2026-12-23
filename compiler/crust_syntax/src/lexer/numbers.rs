//! Numbers and their suffixes.

use crust_diagnostics::{Code, Diagnostic};

use super::{Lexer, is_name_part};
use crate::primitive::primitive;
use crate::token::TokenKind;

impl Lexer<'_> {
    pub(super) fn number(&mut self) -> TokenKind {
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
}
