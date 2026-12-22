//! Finding the name that was probably meant.

/// Longer names are never compared, because the comparison takes time proportional to both lengths.
const LONGEST: usize = 64;

/// The candidate closest to `wanted`, if one is close enough to be a likely typo.
///
/// Two names are close when at most a third of the longer one has to change. The first candidate wins a tie.
pub fn closest<'a>(wanted: &str, candidates: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let distance_to = |candidate: &str| {
        let longer = wanted.len().max(candidate.len());
        let limit = longer.div_ceil(3);
        if longer > LONGEST || wanted.len().abs_diff(candidate.len()) > limit {
            return None;
        }
        let distance = edit_distance(wanted, candidate);
        (distance <= limit && distance < longer).then_some(distance)
    };
    candidates
        .filter_map(|candidate| Some((distance_to(candidate)?, candidate)))
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, candidate)| candidate)
}

/// How many bytes have to be added, removed or replaced to turn `a` into `b`.
fn edit_distance(a: &str, b: &str) -> usize {
    // `row[i]` is the distance between the first `i` bytes of `b` and the part of `a` read so far.
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (read, from) in a.bytes().enumerate() {
        let mut diagonal = row[0];
        row[0] = read + 1;
        for (index, to) in b.bytes().enumerate() {
            let replaced = diagonal + usize::from(from != to);
            diagonal = row[index + 1];
            row[index + 1] = replaced.min(diagonal + 1).min(row[index] + 1);
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_single_letter_changes() {
        for (a, b, want) in
            [("", "", 0), ("abc", "abc", 0), ("abc", "", 3), ("total", "totl", 1), ("kitten", "sitting", 3)]
        {
            assert_eq!(edit_distance(a, b), want, "{a} {b}");
            assert_eq!(edit_distance(b, a), want, "{b} {a}");
        }
    }

    #[test]
    fn the_first_of_equally_close_names_wins() {
        assert_eq!(closest("rat", ["bat", "cat"].into_iter()), Some("bat"));
        assert_eq!(closest("rat", ["elephant"].into_iter()), None);
        assert_eq!(closest("x", ["y"].into_iter()), None, "names with nothing in common are never close");
    }
}
