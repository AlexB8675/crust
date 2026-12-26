//! Finds copies: phis that always have the same value.
//!
//! LLVM finds two equal phis only if no loop is involved. In a loop, each one depends on itself, so they look different.
//! Here all phis start as equal, and are told apart as soon as something shows that they differ.
//!
//! See `docs/compiler/codegen.md`. Nothing here knows about LLVM.

use std::collections::VecDeque;
use std::mem;
use std::ops::Range;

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

/// For each phi, the first one that always has the same value, which can be itself. The phis of a block are next to
/// each other.
pub fn equal_phis(phis: &[Phi]) -> Vec<u32> {
    let blocks = blocks(phis);
    let readers = readers(phis, &blocks);

    // For each phi, the first one that is still taken for equal. At the start, that is the first of all: each block is
    // looked at at least once, which tells apart different blocks and kinds.
    let mut same = vec![0; phis.len()];
    let mut waiting: VecDeque<usize> = (0..blocks.len()).collect();
    let mut waits = vec![true; blocks.len()];
    while let Some(block) = waiting.pop_front() {
        waits[block] = false;
        // All new numbers come before the first change. Otherwise some phis would be compared by old numbers, and others
        // by new ones.
        let next = tell_apart(phis, blocks[block].clone(), &same);
        for (phi, next) in blocks[block].clone().zip(next) {
            if mem::replace(&mut same[phi], next) == next {
                continue;
            }
            for &reader in &readers[phi] {
                if !mem::replace(&mut waits[reader], true) {
                    waiting.push_back(reader);
                }
            }
        }
    }
    same
}

/// The phis of each block.
fn blocks(phis: &[Phi]) -> Vec<Range<usize>> {
    let mut start = 0;
    let ranges = phis.chunk_by(|a, b| a.block == b.block).map(|block| {
        let range = start..start + block.len();
        start = range.end;
        range
    });
    ranges.collect()
}

/// For each phi, the blocks with phis that read it, as places in `blocks`.
fn readers(phis: &[Phi], blocks: &[Range<usize>]) -> Vec<Vec<usize>> {
    let mut readers = vec![Vec::new(); phis.len()];
    for (block, range) in blocks.iter().enumerate() {
        for (_, input) in phis[range.clone()].iter().flat_map(|phi| &phi.inputs) {
            if let Input::Phi(phi) = *input {
                readers[phi as usize].push(block);
            }
        }
    }
    readers
}

/// Compares the phis of one block by their inputs. For each one, the first with the same kind and equal inputs.
fn tell_apart(phis: &[Phi], block: Range<usize>, same: &[u32]) -> Vec<u32> {
    let mut first = FxHashMap::default();
    let next = block.map(|place| {
        let phi = &phis[place];
        let known = |&(from, input): &(u32, Input)| match input {
            Input::Phi(phi) => (from, Input::Phi(same[phi as usize])),
            Input::Other(_) => (from, input),
        };
        let mut inputs: Vec<_> = phi.inputs.iter().map(known).collect();
        // The order says nothing, and a `switch` can lead to the same block several times, with the same value.
        inputs.sort_unstable();
        inputs.dedup();
        *first.entry((phi.kind, inputs)).or_insert(place as u32)
    });
    next.collect()
}

#[cfg(test)]
mod tests {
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

    /// If the time grew with the square of the length, this would take minutes.
    #[test]
    fn long_rows_are_fast() {
        const COUNT: u32 = 50_000;
        for order in [(0..COUNT).collect::<Vec<_>>(), (0..COUNT).rev().collect()] {
            let same = equal_phis(&loops_in_a_row(&order));
            assert!(same.iter().zip(0..).all(|(&same, phi)| same == phi / 2 * 2));
        }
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
                let inputs = sources[block as usize].iter().map(|&from| (from, input(random))).collect();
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
