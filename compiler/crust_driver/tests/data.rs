//! Compares what random programs with structs, enums, arrays, pointers and `match` compute with what Rust makes of the
//! same programs.
//!
//! A failure leaves the program in the test folder. `CRUST_SEEDS=60` tests more programs than usual.

mod common;

use common::{PROFILES, Random, compare_with_rust, data, folder, side_by_side};

/// How many functions are in one file.
const FUNCTIONS: usize = 60;

#[test]
fn random_data_is_the_same_as_in_rust() {
    let folder = folder("data");
    let files = std::env::var("CRUST_SEEDS").map_or(12, |count| count.parse().unwrap());
    let problems = side_by_side(files, |seed| {
        let [in_crust, in_rust] = data::program(Random(seed as u64), FUNCTIONS);
        compare_with_rust(&folder, &seed.to_string(), &in_crust, &in_rust, &PROFILES)
    });
    let problems = problems.concat();
    assert!(problems.is_empty(), "{} differ:\n{}", problems.len(), problems.join("\n"));
}
