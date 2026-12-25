# Using memory that isn't there

A pointer is a plain address. Nothing checks whether the memory behind it still exists. These are undefined:

- using memory after it was freed, or a variable after its block has ended
- using memory before the start or after the end of an array
- freeing memory twice
- using a `*T` whose address isn't a multiple of the alignment of `T`, such as an odd address as `*i32`
- pointer arithmetic that leaves the array it started in, even if the result is never used. One past the end is
  allowed, so that `end` can be compared with.

## Example

`result` ends together with the call of `largest`, so the pointer leads to memory that is used for other things next:

```crust
fn largest(a: i32, b: i32) -> *i32 {
    let mut result = if a > b { a } else { b };
    &result
}

fn main() -> i32 {
    let first = largest(1, 2);
    let second = largest(30, 40);
    *first
}
```

## Symptom

A debug build returns 40, the value of the *second* call. A release build returns whatever is there. Writing through
such a pointer is worse: it changes some other variable, and the program fails much later in a place that has
nothing to do with it. If the address belongs to no memory at all, the program ends with exit code -1073741819
(`0xC0000005`, an access violation).

## How to avoid it

Return values, not pointers to local variables. This returns 2:

```crust
fn largest(a: i32, b: i32) -> i32 {
    if a > b { a } else { b }
}

fn main() -> i32 {
    let first = largest(1, 2);
    let second = largest(30, 40);
    first
}
```

- Pass a slice, `*[T]`, instead of a pointer and a length. All but [release builds](release-builds.md) check the index
  of a slice or an array, and end the program with a message when it is out of range. The index of a `*T` is never
  checked, because nobody knows how many values it leads to.
- Decide for each piece of memory who frees it, and set other pointers to it to an empty value afterwards.
