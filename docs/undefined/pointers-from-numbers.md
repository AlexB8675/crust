# Reaching a variable with the wrong number

An address can be turned into a number, changed, and turned back into a pointer. The number still belongs to the variable
that it was made from, and the optimizer relies on that:

> A pointer made from a number may only be used for a variable if the number was made from the address of that variable.
> An address plus or minus something belongs to the variable that it started in.

"Variable" also means a constant, a text, and a block of memory from a function like `malloc`. So this is undefined:

- adding the distance between two variables to the address of one, to get to the other one
- using the end of one variable for the one that lies behind it, even if the program has compared the two addresses
- guessing the address of a variable

## Example

`moved` has the address of `SECOND`, but it was calculated from the one of `FIRST`:

```crust
struct Settings { width: i32, height: i32 }

static mut FIRST: Settings = Settings { width: 1, height: 2 };
static mut SECOND: Settings = Settings { width: 3, height: 4 };

fn distance(from: *Settings, to: *Settings) -> isize {
    (to as usize) as isize - (from as usize) as isize
}

fn main() -> i32 {
    let distance = distance(&FIRST, &SECOND);
    SECOND.width = 5;
    let moved = ((&FIRST as usize) as isize + distance) as usize as *Settings;
    moved.width = 6;
    SECOND.width
}
```

## Symptom

A debug build returns 6. A release build returns 5: it takes it for granted that `moved` only leads to `FIRST`, so
`SECOND.width` must still be 5. In general, a change gets lost, or a function works with old values.

## How to avoid it

Keep the address of the variable itself, as a pointer or as a number. This returns 6:

```crust
struct Settings { width: i32, height: i32 }

static mut FIRST: Settings = Settings { width: 1, height: 2 };
static mut SECOND: Settings = Settings { width: 3, height: 4 };

fn main() -> i32 {
    let address = &SECOND as usize;
    SECOND.width = 5;
    let moved = address as *Settings;
    moved.width = 6;
    SECOND.width
}
```

To store distances instead of pointers, put everything into one block of memory and count from its start.

These are all fine, because the number was made from the right address and stays in the same variable or block:

- a mark in the low bits: `p as usize | 1`, and `(n & !1usize) as *Node` later
- rounding up inside a block: `((p as usize + 15) & !15usize) as *Item`
- going from a field to its struct, or from one element of an array to another one
- a list whose nodes store the addresses of both neighbours as one number, `before ^ after`
- numbers that were stored in memory or passed to C and back

A pointer to memory that belongs to no variable, such as the registers of a device, can be made from any number.
