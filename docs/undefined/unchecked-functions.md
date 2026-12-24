# Breaking the conditions of an `_unchecked` function

A function whose name ends with `_unchecked` leaves out a check, and trusts you to have done it. Its description
says what must be true. Calling it when that isn't true is undefined.

So far there is one: `get_unchecked(i)`, for arrays and slices. It returns the address of an element, and `i` must
be less than the length.

## Example

```crust
fn get(numbers: *const [i32], at: usize) -> i32 {
    *numbers.get_unchecked(at)
}

fn main() -> i32 {
    let numbers = [1, 2, 3];
    get(&numbers[..], 3)
}
```

## Symptom

It returns whatever comes after the array in memory, and another number in each build. `numbers[at]` would end the
program with a message.

## How to avoid it

Index in the normal way first. When the optimizer can see that an index is always in range, as in a loop up to
`len()`, it removes the check. Only when a measurement shows that a check costs time, make sure of the condition
once, and leave the check out after that. This returns 6:

```crust
fn sum_of_three(numbers: *const [i32], from: usize) -> i32 {
    if numbers.len() < 3 || from > numbers.len() - 3 { return 0; }
    // `from + 2` is in range now.
    *numbers.get_unchecked(from) + *numbers.get_unchecked(from + 1) + *numbers.get_unchecked(from + 2)
}

fn main() -> i32 {
    let numbers = [1, 2, 3];
    sum_of_three(&numbers[..], 0)
}
```
