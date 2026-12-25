# Mistakes that release builds don't check

There are three kinds of builds. Two of them check the program while it runs, and end it with a message when they find
a mistake:

| Build | Optimized | Checks |
|---|---|---|
| debug, without an option | no | yes |
| `--dev` | yes | yes |
| `--release` | yes | no |

A release build relies on there being nothing to find, because the checks can make a loop many times slower. These are
undefined there:

- `a[i]`, where `i` isn't less than the length of the array or slice
- `&a[m..n]`, where `n` is larger than the length, or `m` is larger than `n`, which also goes for `&p[m..n]` with a
  pointer `p`
- `&t[m..n]`, where `m` or `n` is inside a character of the text
- `a / b` and `a % b` on integers, where `b` is 0, or `a` is the smallest number of its type and `b` is -1
- a condition in a `match` that changes the matched value to one that none of the arms below covers

Two other mistakes are checked as well, but have a result in a release build. A number that doesn't fit wraps around,
so `255u8 + 1` is 0, and a shift by too much uses the low bits of the amount.

If the compiler can work out that a calculation or an index always fails, that is an error in every build. `panic!`
isn't a check, but something that the program does, so it is in every build too.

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

A debug or dev build ends with exit code 101 and says where the mistake is:

```
panic at example.crust:4:16: index 3 is out of bounds for length 3
```

A release build adds whatever comes after the array in memory, and returns some other number than 6. Writing to such a
place is worse: it changes something else, and the program fails much later, or lets somebody take it over. Dividing by
zero often ends the program with exit code -1073741676 (`0xC0000094`), but the optimizer may also have left it out.

## How to avoid it

- Run your tests in a debug or dev build. They find every such mistake that the tests reach.
- If only a release build does something strange, try `--dev`. It is optimized in the same way, and ends with a message
  if the reason is one of these.
- Look at numbers that come from outside, such as from a file or a user, before you use them. Release builds need this
  as well, so it belongs in the program.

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
