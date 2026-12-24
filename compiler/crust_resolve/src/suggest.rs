//! Finding the name that was probably meant.

/// Longer names are never compared, because the comparison takes time proportional to both lengths.
const LONGEST: usize = 64;
/// How many pairs of letters are compared for one program, which takes about 0.1 seconds. Every unknown name is
/// compared with every other name, so a large file with many mistakes would take minutes without a limit.
const MOST_WORK: usize = 50_000_000;

/// The same for each of many modules or functions. It is enough to compare a name with a few thousand others.
const LEAST_WORK: usize = 500_000;

/// Finds similar names, until the work that it may do is used up.
pub struct Suggester {
    work_left: usize,
}

impl Default for Suggester {
    fn default() -> Self {
        Self { work_left: MOST_WORK }
    }
}

impl Suggester {
    /// For one of `count` parts of a program that are checked at the same time. They can't share the work of a single
    /// suggester, because then the results would depend on which one comes first.
    pub fn for_one_of(count: usize) -> Self {
        Self { work_left: (MOST_WORK / count.max(1)).max(LEAST_WORK) }
    }

    /// The candidate closest to `wanted`, if one is close enough to be a likely typo.
    ///
    /// Two names are close when at most a third of the longer one has to change. The first candidate wins a tie.
    pub fn closest<'a>(
        &mut self,
        wanted: &str,
        candidates: impl Iterator<Item = &'a str>,
    ) -> Option<&'a str> {
        let mut best: Option<(usize, &str)> = None;
        for candidate in candidates {
            let longer = wanted.len().max(candidate.len());
            let limit = (longer / 3).max(1);
            let is_compared = longer <= LONGEST && wanted.len().abs_diff(candidate.len()) <= limit;
            let work = if is_compared { wanted.len() * candidate.len() } else { 1 };
            // Half a search could miss the best name, so it has no result.
            self.work_left = self.work_left.checked_sub(work)?;
            if !is_compared {
                continue;
            }
            let distance = edit_distance(wanted, candidate);
            let is_close = distance <= limit && distance < longer;
            if is_close && best.is_none_or(|(least, _)| distance < least) {
                best = Some((distance, candidate));
            }
        }
        best.map(|(_, candidate)| candidate)
    }
}

/// How many changes turn `a` into `b`: adding, removing or replacing a byte, or swapping two neighbours.
fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    // `row[i]` is the distance between the first `i` bytes of `b` and the part of `a` read so far. The other
    // two rows are the same for one and two bytes less of `a`.
    let mut row: Vec<usize> = (0..=b.len()).collect();
    let (mut last, mut second_last) = (row.clone(), row.clone());
    for read in 1..=a.len() {
        std::mem::swap(&mut second_last, &mut last);
        std::mem::swap(&mut last, &mut row);
        row[0] = read;
        for index in 1..=b.len() {
            let replaced = last[index - 1] + usize::from(a[read - 1] != b[index - 1]);
            row[index] = replaced.min(last[index] + 1).min(row[index - 1] + 1);
            let is_swap = read > 1 && index > 1 && a[read - 2..read] == [b[index - 1], b[index - 2]];
            if is_swap {
                row[index] = row[index].min(second_last[index - 2] + 1);
            }
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_single_letter_changes() {
        for (a, b, want) in [
            ("", "", 0),
            ("abc", "abc", 0),
            ("abc", "", 3),
            ("total", "totl", 1),
            ("kitten", "sitting", 3),
            ("gte", "get", 1),
            ("funtcion", "function", 1),
            ("abcd", "badc", 2),
            ("aab", "baa", 2),
        ] {
            assert_eq!(edit_distance(a, b), want, "{a} {b}");
            assert_eq!(edit_distance(b, a), want, "{b} {a}");
        }
    }

    #[test]
    fn the_first_of_equally_close_names_wins() {
        let closest =
            |wanted, names: &[&'static str]| Suggester::default().closest(wanted, names.iter().copied());
        assert_eq!(closest("rat", &["bat", "cat"]), Some("bat"));
        assert_eq!(closest("rat", &["elephant"]), None);
        assert_eq!(closest("gte", &["late", "get"]), Some("get"), "swapped letters are one mistake");
        assert_eq!(closest("x", &["y"]), None, "names with nothing in common are never close");
        assert_eq!(closest("foo", &["bool"]), None, "half of it would have to change");
    }

    #[test]
    fn the_work_for_one_file_is_limited() {
        let mut suggester = Suggester::default();
        let names: Vec<String> = (0..10_000).map(|index| format!("some_function_{index}")).collect();
        let mut suggest = || suggester.closest("some_funtcion_5", names.iter().map(String::as_str));
        assert_eq!(suggest(), Some("some_function_5"));
        assert!((0..1_000).any(|_| suggest().is_none()));
    }
}
