//! Finds copies: phis that always have the same value.
//!
//! LLVM finds two equal phis only if no loop is involved. In a loop, each one depends on itself, so they look different.
//! Here all phis start as equal, and are told apart as soon as something shows that they differ.
//!
//! See `docs/compiler/codegen.md`. Nothing here knows about LLVM.

use std::hash::Hash;
use std::mem;

use rustc_hash::FxHashMap;

/// Where a phi gets its value from.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Input {
    /// Another phi of the function, by its place in the list.
    Phi(u32),
    /// Any other value. It is equal only to itself.
    Other(u32),
}

/// A phi: a value that depends on the block that the program came from.
#[derive(Clone, Debug)]
pub struct Phi {
    pub block: u32,
    /// Phis of different kinds are never equal.
    pub kind: u32,
    /// The block that the program came from, and the value for it.
    pub inputs: Vec<(u32, Input)>,
}

/// For each phi, the first one that always has the same value, which can be itself.
///
/// Phis in one group are still taken for equal. A group is split if its phis get their values from different groups, and
/// that can split others.
///
/// The largest part stays the old group. So whenever a phi gets a new group, that has at most half the size, which can
/// happen no more than 20 times if there are a million phis. Only then do the phis that read it have to be compared again.
pub fn equal_phis(phis: &[Phi]) -> Vec<u32> {
    let mut groups = Groups::new(phis);
    while let Some(group) = groups.waiting.pop() {
        groups.split(group);
    }
    let mut first = vec![None; groups.groups.len()];
    (0..).zip(&groups.group_of).map(|(phi, &group)| *first[group as usize].get_or_insert(phi)).collect()
}

/// An input of a phi: the phi, and the place in its list.
type Place = (u32, u32);

struct Groups<'a> {
    phis: &'a [Phi],
    /// The inputs that get their value from each phi.
    readers: Vec<Vec<Place>>,
    group_of: Vec<u32>,
    /// Where each phi is in the list of its group.
    index: Vec<u32>,
    groups: Vec<Group>,
    /// The groups with inputs that have changed.
    waiting: Vec<u32>,
}

struct Group {
    phis: Vec<u32>,
    /// The inputs whose own group is a new one since this group was split for the last time.
    changed: Vec<Place>,
}

impl<'a> Groups<'a> {
    /// The groups as they are if all phis have the same value: only the kind, the block and the other inputs count.
    fn new(phis: &'a [Phi]) -> Self {
        let mut readers = vec![Vec::new(); phis.len()];
        let mut parts = Parts::new();
        for (place, phi) in (0..).zip(phis) {
            let mut inputs = phi.inputs.clone();
            for (index, (_, input)) in (0..).zip(&mut inputs) {
                if let Input::Phi(from) = input {
                    readers[*from as usize].push((place, index));
                    *from = 0;
                }
            }
            parts.add(place, (phi.block, phi.kind, without_order(inputs)));
        }
        let count = phis.len();
        let (group_of, index) = (vec![0; count], vec![0; count]);
        let mut groups = Self { phis, readers, group_of, index, groups: Vec::new(), waiting: Vec::new() };
        groups.add(parts.lists);
        groups
    }

    /// Splits a group whose phis don't all get their values from the same groups any more.
    fn split(&mut self, group: u32) {
        let mut changed = mem::take(&mut self.groups[group as usize].changed);
        changed.sort_unstable();
        // All inputs were equal before, and a new group is never equal to an old one. So the changes are enough to compare
        // phis, and those without any stay together.
        let mut parts = Parts::new();
        for changed in changed.chunk_by(|(a, _), (b, _)| a == b) {
            let phi = changed[0].0;
            let inputs = changed.iter().map(|&(_, index)| {
                let (from, input) = self.phis[phi as usize].inputs[index as usize];
                let Input::Phi(input) = input else { unreachable!("only phis have groups") };
                (from, self.group_of[input as usize])
            });
            parts.add(phi, without_order(inputs.collect()));
            self.take_out(phi);
        }
        let mut parts = parts.lists;
        let rest = &mut self.groups[group as usize].phis;
        if let Some(largest) = parts.iter_mut().max_by_key(|part| part.len())
            && largest.len() > rest.len()
        {
            let rest = mem::replace(rest, mem::take(largest));
            self.enter(group);
            parts.push(rest);
        }
        self.add(parts);
    }

    /// Makes a new group of each list that isn't empty.
    fn add(&mut self, lists: Vec<Vec<u32>>) {
        let first = self.groups.len();
        for phis in lists.into_iter().filter(|phis| !phis.is_empty()) {
            self.groups.push(Group { phis, changed: Vec::new() });
            self.enter(self.groups.len() as u32 - 1);
        }
        // All phis have their new groups by now, so each change goes to the right one.
        for group in first..self.groups.len() {
            for index in 0..self.groups[group].phis.len() {
                self.tell_readers(self.groups[group].phis[index]);
            }
        }
    }

    /// Notes in which group its phis are, and where.
    fn enter(&mut self, group: u32) {
        for (index, &phi) in (0..).zip(&self.groups[group as usize].phis) {
            self.group_of[phi as usize] = group;
            self.index[phi as usize] = index;
        }
    }

    /// Removes a phi from the list of its group.
    fn take_out(&mut self, phi: u32) {
        let index = self.index[phi as usize];
        let phis = &mut self.groups[self.group_of[phi as usize] as usize].phis;
        phis.swap_remove(index as usize);
        if let Some(&moved) = phis.get(index as usize) {
            self.index[moved as usize] = index;
        }
    }

    /// Notes that a phi has a new group in the groups of all phis that read it.
    fn tell_readers(&mut self, phi: u32) {
        for &place in &self.readers[phi as usize] {
            let group = self.group_of[place.0 as usize];
            let changed = &mut self.groups[group as usize].changed;
            if changed.is_empty() {
                self.waiting.push(group);
            }
            changed.push(place);
        }
    }
}

/// Lists of phis with the same key, in the order in which the keys are first seen.
struct Parts<K> {
    lists: Vec<Vec<u32>>,
    list_of: FxHashMap<K, usize>,
}

impl<K: Eq + Hash> Parts<K> {
    fn new() -> Self {
        Self { lists: Vec::new(), list_of: FxHashMap::default() }
    }

    fn add(&mut self, phi: u32, key: K) {
        let list = *self.list_of.entry(key).or_insert(self.lists.len());
        if list == self.lists.len() {
            self.lists.push(Vec::new());
        }
        self.lists[list].push(phi);
    }
}

/// The order of inputs says nothing, and a `switch` can lead to the same block several times, with the same value.
fn without_order<T: Ord>(mut inputs: Vec<T>) -> Vec<T> {
    inputs.sort_unstable();
    inputs.dedup();
    inputs
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::Input::{Other, Phi as Of};
    use super::*;

    fn phi(block: u32, inputs: &[(u32, Input)]) -> Phi {
        Phi { block, kind: 0, inputs: inputs.to_vec() }
    }

    /// Block 0 leads to the loop in block 1. Both values start as `Other(0)` and get `Other(1)` in each round.
    #[test]
    fn copies_are_equal() {
        let copy = phi(1, &[(0, Other(0)), (1, Other(1))]);
        assert_eq!(equal_phis(&[copy.clone(), copy]), [0, 0]);
        assert_eq!(equal_phis(&[]), []);
    }

    /// Block 1 is a loop with an `if` in it, whose ways meet in block 3. The phis there need those in block 1, and the
    /// other way round.
    #[test]
    fn copies_that_need_each_other_are_equal() {
        let top = |below| phi(1, &[(0, Other(0)), (3, Of(below))]);
        let below = |top| phi(3, &[(1, Of(top)), (2, Other(1))]);
        assert_eq!(equal_phis(&[top(2), top(3), below(0), below(1)]), [0, 0, 2, 2]);

        // `(a, b) = (b, a)` in each round, with the same start.
        let takes = |other| phi(1, &[(0, Other(0)), (1, Of(other))]);
        assert_eq!(equal_phis(&[takes(1), takes(0)]), [0, 0]);
    }

    #[test]
    fn one_difference_is_enough() {
        let first = phi(1, &[(0, Other(0)), (1, Other(1)), (2, Other(2))]);
        let others = [
            ("the start", phi(1, &[(0, Other(9)), (1, Other(1)), (2, Other(2))])),
            ("one way back", phi(1, &[(0, Other(0)), (1, Other(1)), (2, Other(9))])),
            ("two ways swapped", phi(1, &[(0, Other(0)), (1, Other(2)), (2, Other(1))])),
            ("a phi and another value", phi(1, &[(0, Other(0)), (1, Of(1)), (2, Other(2))])),
            ("the kind", Phi { kind: 1, ..first.clone() }),
            ("the block", Phi { block: 2, ..first.clone() }),
        ];
        for (difference, other) in others {
            assert_eq!(equal_phis(&[first.clone(), other]), [0, 1], "{difference}");
        }

        // `(a, b) = (b, a)` with different starts.
        let takes = |start, other| phi(1, &[(0, Other(start)), (1, Of(other))]);
        assert_eq!(equal_phis(&[takes(0, 1), takes(1, 0)]), [0, 1]);
        // Two variables that follow two others, which differ.
        let follows = |other| phi(1, &[(0, Other(0)), (1, Of(other))]);
        let differ = |value| phi(1, &[(0, Other(0)), (1, Other(value))]);
        assert_eq!(equal_phis(&[follows(2), follows(3), differ(1), differ(2)]), [0, 1, 2, 3]);
    }

    #[test]
    fn one_block_can_come_twice() {
        let once = phi(1, &[(0, Other(0)), (2, Other(1))]);
        let twice = phi(1, &[(2, Other(1)), (0, Other(0)), (2, Other(1))]);
        assert_eq!(equal_phis(&[once, twice]), [0, 0]);
    }

    #[test]
    fn a_loop_that_is_never_reached() {
        assert_eq!(equal_phis(&[phi(1, &[(1, Of(0))]), phi(1, &[(1, Of(1))])]), [0, 0]);
        assert_eq!(equal_phis(&[phi(1, &[]), phi(2, &[])]), [0, 1]);
    }

    /// Three loops, one after the other. Both values of each one start with those of the loop before.
    #[test]
    fn the_order_of_blocks_does_not_matter() {
        for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
            let phis = loops_in_a_row(&order);
            assert_eq!(equal_phis(&phis), [0, 0, 2, 2, 4, 4], "{order:?}");
        }
    }

    /// The time must not grow with the square of the size. If it did, each of these would take minutes.
    const LARGE: u32 = 50_000;

    fn equal_phis_in_time(phis: &[Phi]) -> Vec<u32> {
        let start = Instant::now();
        let same = equal_phis(phis);
        assert!(start.elapsed().as_secs() < 5, "took {:?}", start.elapsed());
        same
    }

    #[test]
    fn long_rows_are_fast() {
        for order in [(0..LARGE).collect::<Vec<_>>(), (0..LARGE).rev().collect()] {
            let same = equal_phis_in_time(&loops_in_a_row(&order));
            assert!(same.iter().zip(0..).all(|(&same, phi)| same == phi / 2 * 2));
        }
    }

    /// In each round of a loop, every variable gets the value of the next one. Only the last one gets a new value, and
    /// each step of the search tells apart one more.
    #[test]
    fn values_that_move_through_many_variables() {
        let next = |variable| if variable == LARGE - 1 { Other(1) } else { Of(variable + 1) };
        let phis: Vec<_> = (0..LARGE).map(|variable| phi(1, &[(0, Other(0)), (1, next(variable))])).collect();
        assert!(equal_phis_in_time(&phis).into_iter().eq(0..LARGE));
    }

    /// Two chains of phis, the last ones first, that start with different values. So each step of the search tells apart
    /// two more. Block 0 comes before both. The phis in it read one phi after the other.
    fn read_by_block_0(reader: impl Fn(&dyn Fn(u32) -> Input) -> Vec<Phi>) -> Vec<Phi> {
        let count = reader(&|_| Other(0)).len() as u32;
        // The phi of the second chain in block `step + 1`. That of the first one comes before it.
        let place = |step: u32| Of(count + 2 * (LARGE - 1 - step) + 1);
        let mut phis = reader(&place);
        for step in (0..LARGE).rev() {
            let before = |chain| match step.checked_sub(1) {
                Some(step) => Of(count + 2 * (LARGE - 1 - step) + chain),
                None => Other(chain),
            };
            phis.extend([0, 1].map(|chain| phi(step + 1, &[(step, before(chain))])));
        }
        phis
    }

    #[test]
    fn one_block_that_reads_a_long_chain() {
        // All different, or two of each.
        for copies in [1, 2] {
            let phis = read_by_block_0(|place| {
                let reader = |number| phi(0, &[(1, Other(number / copies)), (2, place(number / copies))]);
                (0..LARGE).map(reader).collect()
            });
            let same = equal_phis_in_time(&phis);
            let expected = |phi: u32| if phi < LARGE { phi / copies * copies } else { phi };
            assert!(same.into_iter().eq((0..phis.len() as u32).map(expected)), "{copies}");
        }
    }

    #[test]
    fn one_phi_that_reads_a_long_chain() {
        let phis = read_by_block_0(|place| {
            let inputs: Vec<_> = (0..LARGE).map(|step| (step, place(step))).collect();
            vec![phi(0, &inputs); 2]
        });
        let same = equal_phis_in_time(&phis);
        assert_eq!(same[..2], [0, 0]);
        assert!(same[2..].iter().copied().eq(2..phis.len() as u32));
    }

    /// Two copies in each loop. `order` tells which loop comes where in the list.
    fn loops_in_a_row(order: &[u32]) -> Vec<Phi> {
        let mut places = vec![0; order.len()];
        for (place, &number) in (0..).zip(order) {
            places[number as usize] = place;
        }
        let copies = order.iter().flat_map(|&number| {
            let (before, block) = (2 * number, 2 * number + 1);
            [0, 1].map(|copy| {
                let phi_of = |number: u32| Of(2 * places[number as usize] + copy);
                let start = number.checked_sub(1).map_or(Other(0), phi_of);
                phi(block, &[(before, start), (block, phi_of(number))])
            })
        });
        copies.collect()
    }

    // Random functions

    /// Always the same numbers, so that a failure comes again.
    struct Random(u64);

    impl Random {
        /// A number below `end`.
        fn below(&mut self, end: u32) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            ((self.0 >> 20) % u64::from(end)) as u32
        }
    }

    /// A function of up to 6 blocks. The program starts in block 0.
    struct Sample {
        /// The blocks that lead to each block.
        sources: Vec<Vec<u32>>,
        /// The blocks in which each value that isn't a phi changes.
        homes: Vec<u32>,
        phis: Vec<Phi>,
    }

    impl Sample {
        fn new(random: &mut Random) -> Self {
            let blocks = 2 + random.below(5);
            let mut sources = vec![Vec::new()];
            for block in 1..blocks {
                let mut from: Vec<_> = (0..blocks).filter(|_| random.below(3) == 0).collect();
                if from.is_empty() {
                    from.push(random.below(block));
                }
                sources.push(from);
            }
            let homes: Vec<_> = (0..1 + random.below(3)).map(|_| random.below(blocks)).collect();

            let mut places: Vec<u32> = Vec::new();
            let turn = random.below(blocks);
            for block in (0..blocks).map(|block| (block + turn) % blocks).filter(|&block| block != 0) {
                places.extend((0..random.below(4)).map(|_| block));
            }
            let count = places.len() as u32;
            let phis = places.iter().map(|&block| {
                let input = |random: &mut Random| match random.below(3) {
                    0 => Other(random.below(homes.len() as u32)),
                    _ => Of(random.below(count)),
                };
                let mut inputs: Vec<_> =
                    sources[block as usize].iter().map(|&from| (from, input(random))).collect();
                // The order says nothing, and one block can come twice.
                let turn = random.below(inputs.len() as u32);
                inputs.rotate_left(turn as usize);
                if random.below(4) == 0 {
                    inputs.push(inputs[0]);
                }
                Phi { block, kind: u32::from(random.below(9) == 0), inputs }
            });
            let phis = phis.collect();
            Sample { sources, homes, phis }
        }

        /// Runs the function along random ways. At each step, `see` gets the block and the values of all phis.
        fn run(&self, random: &mut Random, mut see: impl FnMut(u32, &[u64])) {
            let mut values = vec![0; self.phis.len()];
            let mut others = vec![0; self.homes.len()];
            let mut fresh = 0;
            let mut block = 0;
            for _ in 0..60 {
                for (other, _) in others.iter_mut().zip(&self.homes).filter(|(_, home)| **home == block) {
                    fresh += 1;
                    *other = fresh;
                }
                let leads_there = |to: &u32| self.sources[*to as usize].contains(&block);
                let next: Vec<_> = (0..self.sources.len() as u32).filter(leads_there).collect();
                if next.is_empty() {
                    return;
                }
                let to = next[random.below(next.len() as u32) as usize];
                let before = values.clone();
                for (value, phi) in values.iter_mut().zip(&self.phis).filter(|(_, phi)| phi.block == to) {
                    let (_, input) = phi.inputs.iter().find(|(from, _)| *from == block).unwrap();
                    *value = match *input {
                        Of(phi) => before[phi as usize],
                        Other(other) => others[other as usize],
                    };
                }
                block = to;
                see(block, &values);
            }
        }
    }

    /// Slow, but easy to check: all pairs start as equal, and each one is told apart as soon as one input differs.
    fn slow_search(phis: &[Phi]) -> Vec<u32> {
        let pair = |a: &Phi, b: &Phi| a.block == b.block && a.kind == b.kind;
        let mut equal: Vec<Vec<bool>> =
            phis.iter().map(|a| phis.iter().map(|b| pair(a, b)).collect()).collect();
        let mut changed = true;
        while changed {
            changed = false;
            for a in 0..phis.len() {
                for b in 0..phis.len() {
                    let agree = |&(from, input): &(u32, Input)| {
                        let (_, other) = phis[b].inputs.iter().find(|other| other.0 == from).unwrap();
                        match (input, *other) {
                            (Of(input), Of(other)) => equal[input as usize][other as usize],
                            (input, other) => input == other,
                        }
                    };
                    if equal[a][b] && !phis[a].inputs.iter().all(agree) {
                        equal[a][b] = false;
                        changed = true;
                    }
                }
            }
        }
        equal.iter().map(|row| row.iter().position(|equal| *equal).unwrap() as u32).collect()
    }

    #[test]
    fn same_as_a_slow_search() {
        let mut random = Random(1);
        for number in 0..20_000 {
            let sample = Sample::new(&mut random);
            assert_eq!(equal_phis(&sample.phis), slow_search(&sample.phis), "{number}: {:?}", sample.phis);
        }
    }

    #[test]
    fn equal_phis_are_equal_when_run() {
        let mut random = Random(2);
        let mut with_copies = 0;
        for number in 0..20_000 {
            let sample = Sample::new(&mut random);
            let same = equal_phis(&sample.phis);
            with_copies += u32::from(same.iter().zip(0..).any(|(&same, phi)| same != phi));
            sample.run(&mut random, |block, values| {
                for (phi, &same) in
                    same.iter().enumerate().filter(|(phi, _)| sample.phis[*phi].block == block)
                {
                    assert_eq!(values[phi], values[same as usize], "{number}, phi {phi}: {:?}", sample.phis);
                }
            });
        }
        assert!(with_copies >= 1_000, "only {with_copies} functions have copies, so this test says little");
    }
}
