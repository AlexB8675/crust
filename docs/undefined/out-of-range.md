# Leaving an array, a slice or a text

Debug builds check every index and every range, and end the program with a message if one is wrong. Release builds
don't check them, because a check for each value can keep the optimizer from working on several values at once. These
are undefined in a release build:

- `a[i]`, where `i` isn't less than the length
- `&a[m..n]`, where `n` is larger than the length, or `m` is larger than `n`
- `&p[m..n]` with a pointer `p`, where `m` is larger than `n`

How many values a pointer leads to isn't known. So for a `*T`, not even debug builds check an index or whether a range
goes too far. See [Using memory that isn't there](invalid-pointers.md).

If the compiler can work out that an index or a range of an array is wrong, that is an error in every build. Cutting a
character of a text in half also ends the program in every build.

## Example

The loop runs once too often, because of `<=`:

```crust
fn total(numbers: *const [i32]) -> i32 {
    let (mut sum, mut i) = (0, 0);
    while i <= numbers.len() {
        sum += numbers[i];
        i += 1;
    }
    sum
}

fn main() -> i32 {
    let numbers = [1, 2, 3];
    total(&numbers)
}
```

## Symptom

A debug build ends with exit code 101 and says where the mistake is:

```
panic at example.crust:4:16: index 3 is out of bounds for length 3
```

A release build adds whatever comes after the array in memory, and returns some other number than 6. Writing to such a
place is worse: it changes something else, and the program fails much later, or lets somebody take it over.

## How to avoid it

- Run your tests in debug builds. They find every wrong index that the tests reach.
- Compare a number that comes from outside, such as from a file or a user, with the length yourself. Release builds
  need this check as well, and so it belongs into the program.

This returns 8, because there is no price with the number 40:

```crust
fn price(prices: *const [i32], number: usize) -> i32 {
    if number >= prices.len() { return 0; }
    prices[number]
}

fn main() -> i32 {
    let prices = [5, 8, 12];
    price(&prices, 1) + price(&prices, 40)
}
```
