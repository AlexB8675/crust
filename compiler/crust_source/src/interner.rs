//! Names stored once each, so the compiler can compare and copy them as numbers.

use rustc_hash::FxHashMap;

use crate::IdVec;

crate::define_id!(
    /// A name in an [`Interner`]. Equal names have equal symbols.
    pub struct Symbol
);

/// Names with a meaning of their own. Every interner starts with them, so they are the same everywhere.
macro_rules! known_names {
    ($($name:ident $text:literal)*) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        enum Known { $($name),* }

        impl Symbol {
            $(pub const $name: Symbol = Symbol(Known::$name as u32);)*
        }

        const KNOWN: &[&str] = &[$($text),*];
    };
}

known_names! {
    UNDERSCORE "_" SELF_VALUE "self" SELF_TYPE "Self" LEN "len" EMPTY ""
}

pub struct Interner {
    texts: IdVec<Symbol, Box<str>>,
    symbols: FxHashMap<Box<str>, Symbol>,
}

impl Default for Interner {
    fn default() -> Self {
        let mut interner = Self { texts: IdVec::new(), symbols: FxHashMap::default() };
        KNOWN.iter().for_each(|text| _ = interner.intern(text));
        interner
    }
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

    /// Adds all names of another interner, and returns the symbol here for each symbol there.
    pub fn absorb(&mut self, other: Interner) -> IdVec<Symbol, Symbol> {
        other.texts.iter().map(|text| self.intern(text)).collect()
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

    #[test]
    fn names_of_another_interner_can_be_taken_in() {
        let (mut names, mut other) = (Interner::default(), Interner::default());
        let a = names.intern("a");
        let symbols = [other.intern("b"), other.intern("a"), Symbol::LEN];
        let new = names.absorb(other);
        let found = symbols.map(|symbol| new[symbol]);
        assert_eq!(found.map(|symbol| names.get(symbol)), ["b", "a", "len"]);
        assert_eq!((found[1], found[2]), (a, Symbol::LEN));
    }

    #[test]
    fn known_names_are_always_there() {
        let mut names = Interner::default();
        assert_eq!(names.get(Symbol::UNDERSCORE), "_");
        assert_eq!(names.intern("_"), Symbol::UNDERSCORE);
    }
}
