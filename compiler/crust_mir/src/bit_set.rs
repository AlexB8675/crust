//! A set of small numbers.

const BITS: usize = u64::BITS as usize;

/// A set of numbers below [`BitSet::LIMIT`], with one bit for each.
///
/// Analyses that need one for every block of a function go through larger numbers of things in groups of this
/// size. That bounds the memory they need, whatever the function looks like.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
pub struct BitSet {
    words: [u64; BitSet::LIMIT / BITS],
}

impl BitSet {
    pub const LIMIT: usize = 1024;
    pub const EMPTY: Self = Self { words: [0; Self::LIMIT / BITS] };
    pub const FULL: Self = Self { words: [u64::MAX; Self::LIMIT / BITS] };

    pub fn insert(&mut self, item: usize) {
        self.words[item / BITS] |= 1 << (item % BITS);
    }

    pub fn remove(&mut self, item: usize) {
        self.words[item / BITS] &= !(1 << (item % BITS));
    }

    pub fn contains(&self, item: usize) -> bool {
        self.words[item / BITS] & (1 << (item % BITS)) != 0
    }

    pub fn is_empty(&self) -> bool {
        self.words.iter().all(|word| *word == 0)
    }

    /// Everything in this set that isn't in `other`.
    pub fn without(mut self, other: &Self) -> Self {
        self.combine(other, |own, other| own & !other);
        self
    }

    /// The numbers in this set, from small to large.
    pub fn iter(&self) -> impl Iterator<Item = usize> {
        (0..Self::LIMIT).filter(|item| self.contains(*item))
    }

    /// Adds everything in `other`, and returns whether anything was new.
    pub fn union(&mut self, other: &Self) -> bool {
        self.combine(other, |own, other| own | other)
    }

    /// Keeps only what is in `other` too, and returns whether anything was removed.
    pub fn intersect(&mut self, other: &Self) -> bool {
        self.combine(other, |own, other| own & other)
    }

    fn combine(&mut self, other: &Self, join: impl Fn(u64, u64) -> u64) -> bool {
        let mut changed = false;
        for (own, other) in self.words.iter_mut().zip(&other.words) {
            let joined = join(*own, *other);
            changed |= joined != *own;
            *own = joined;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(items: &[usize]) -> BitSet {
        let mut set = BitSet::default();
        items.iter().for_each(|item| set.insert(*item));
        set
    }

    #[test]
    fn insert_and_remove() {
        let mut items = set(&[0, 63, 64, 199]);
        assert!([0, 63, 64, 199].iter().all(|item| items.contains(*item)));
        assert!(!items.contains(1) && !items.contains(128));
        items.remove(64);
        assert!(!items.contains(64) && items.contains(63));
    }

    #[test]
    fn differences() {
        let items = set(&[3, 64, 1023]);
        assert_eq!(items.iter().collect::<Vec<_>>(), [3, 64, 1023]);
        assert_eq!(items.without(&set(&[3, 5])), set(&[64, 1023]));
        assert!(items.without(&BitSet::FULL).is_empty() && !items.without(&BitSet::EMPTY).is_empty());
    }

    #[test]
    fn joining_says_whether_anything_changed() {
        let mut items = set(&[1, 100]);
        assert!(items.union(&set(&[2, 100])));
        assert!(!items.union(&set(&[2])));
        assert_eq!(items, set(&[1, 2, 100]));
        assert!(items.intersect(&set(&[2, 100, 150])));
        assert!(!items.intersect(&set(&[2, 100])));
        assert_eq!(items, set(&[2, 100]));
    }
}
