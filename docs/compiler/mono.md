# Choosing functions (`crust_mono`)

## Purpose

Decides which functions become machine code. `reachable` starts at `main` and follows every call, so
functions that nothing calls cost nothing. Declarations of C functions are included when they are used.

Generic functions arrive in milestone 3. They will be specialized here, once for each set of types they
are used with, which is where the name comes from.

## Result

A list of function ids: `main` first, then the others in the order in which their first call is found.
The order depends only on the source, so the same program always gives the same object file.

## Algorithm

One pass over a growing list: take the next function, look at the calls at the ends of its blocks, and add
the ones that are new. Each function and each block is visited once.

## Example

```crust
fn b() { }
fn c() { b(); }
fn a() { b(); }
fn main() { a(); }
```

The result is `main`, `a`, `b`. Nothing calls `c`, so it is left out.
