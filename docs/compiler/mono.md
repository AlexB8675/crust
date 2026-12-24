# Choosing functions and globals (`crust_mono`)

## Purpose

Decides what gets into the program. `reachable` starts at `main` and follows every call, so functions that nothing
calls cost nothing. Declarations of C functions are included when they are used. Global variables, and constants that
are in memory, are included when such a function takes their address, or when another one of them contains it.

Generic functions arrive in milestone 3. They will be specialized here, once for each set of types they
are used with, which is where the name comes from.

## Result

`Reachable` has a list of function ids, with `main` first and then the others in the order in which their first call
is found, and a list of globals in the order in which they are found. The order depends only on the source, so the
same program always gives the same object file.

## Algorithm

One pass over a growing list: take the next function, look at its steps and at the calls at the ends of its blocks,
and add what is new. Each function and each block is visited once. Then the same goes for the values of the globals.
Values can share parts, as in `const B: [T; 2] = [A, A];`, and each part is looked at once.

The driver then adds up the sizes of the globals. Windows doesn't start programs with much more than 1.9 GB, so that is an E0312.

## Example

```crust
fn b() { }
fn c() { b(); }
fn a() { b(); }
fn main() { a(); }
```

The result is `main`, `a`, `b`. Nothing calls `c`, so it is left out.

```crust
struct Node { value: i32, next: *const Node }
static A: Node = Node { value: 1, next: &B };
static B: Node = Node { value: 2, next: &A };
static mut UNUSED: i32 = 0;
fn main() -> i32 { A.value }
```

Here the globals are `A`, and `B` because its address is in `A`.
