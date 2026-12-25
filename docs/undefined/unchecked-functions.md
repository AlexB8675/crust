# Breaking the conditions of an `_unchecked` function

A function whose name ends with `_unchecked` leaves out a check, and trusts you to have done it. Its description
says what must be true. Calling it when that isn't true is undefined.

So far there is one: `get_unchecked(i)`, for arrays and slices. It returns the address of an element, and `i` must
be less than the length. Unlike an index in brackets, it is never checked, whatever the build.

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

It returns whatever comes after the array in memory, and another number in each build. With `numbers[at]`, a debug
or dev build would end with a message.

## How to avoid it

Index in the normal way: release builds [don't check it](release-builds.md), so it is just as fast there, and the other
builds find your mistakes. Only when those are too slow, make sure of the condition once, and leave the check out after
that. This returns 6:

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
