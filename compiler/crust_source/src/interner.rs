//! Names stored once each, so the compiler can compare and copy them as numbers.

use rustc_hash::FxHashMap;

use crate::IdVec;

crate::define_id!(
    /// A name in an [`Interner`]. Equal names have equal symbols.
    pub struct Symbol
);

#[derive(Default)]
pub struct Interner {
    texts: IdVec<Symbol, Box<str>>,
    symbols: FxHashMap<Box<str>, Symbol>,
}

impl Interner {
    /// Returns the symbol for `text`, adding it if it is new.
    pub fn intern(&mut self, text: &str) -> Symbol {
        if let Some(&symbol) = self.symbols.get(text) {
            return symbol;
        }
        let symbol = self.texts.push(text.into());
        self.symbols.insert(text.into(), symbol);
        symbol
    }

    pub fn get(&self, symbol: Symbol) -> &str {
        &self.texts[symbol]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interning_the_same_text_gives_the_same_symbol() {
        let mut names = Interner::default();
        let (a, b, again) = (names.intern("a"), names.intern("b"), names.intern("a"));
        assert_eq!(a, again);
        assert_ne!(a, b);
        assert_eq!(names.get(a), "a");
        assert_eq!(names.get(b), "b");
    }
}
