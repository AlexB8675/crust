# Reading uninitialized memory

Memory has no value until something was written to it. That goes for memory from `malloc`, and for the unused bytes
between and after the fields of a struct, called padding. Variables are no problem: the compiler doesn't let you
read one that may have no value ([E0316](../errors/E0316.md)).

## Example

`malloc` doesn't clear the memory, so `counts[2]` has no value that could be increased:

```crust
extern "C" {
    fn malloc(size: usize) -> *u8;
}

fn main() -> i32 {
    let counts = malloc(4 * 4) as *i32;
    counts[2] += 1;
    counts[2]
}
```

## Symptom

It returns 1 if the memory happens to be zero, as it often is at the start of a program, and any other number later
on. The optimizer may also use a different value for each read, so that `x == x` is false.

## How to avoid it

Write everything before you read it, or use `calloc`, which clears the memory. This returns 1:

```crust
extern "C" {
    fn calloc(count: usize, size: usize) -> *u8;
}

fn main() -> i32 {
    let counts = calloc(4, 4) as *i32;
    counts[2] += 1;
    counts[2]
}
```

Compare structs field by field, not as bytes. In `struct Entry { kind: u8, size: i32 }`, three bytes after `kind` are
padding.
