# Type checking (`crust_typeck`)

## Purpose

Finds the type of every expression and variable, and checks that they fit together. Function signatures
are always written out, so each body is checked on its own.

## Data structures

| Type | What it is |
|---|---|
| `Type`, `TypeId`, `Types` | A type, its number, and the list that stores each type once. |
| `Signature` | The types of a function's parameters and result. |
| `Typed` | The result: all types, all signatures, and the types of each body. |
| `Ty` | A type during checking: known, or a variable that stands for one. |
| `Variables` | What is known about each of those variables. |
| `Expected` | The type needed somewhere, and why. The reason becomes the second marker of an error. |

## Two special types

- **`Never`** is the type of an expression that never finishes: `return`, `break` and `continue`. It fits
  every type, so `if a { return 1; } else { 2 }` is an `i32`.
- **`Error`** is the type of something that has already been reported. It fits every type and turns off
  every check it takes part in, so one mistake gives one error.

## Invariants

- Without errors, every expression and variable has a type other than `Error`.
- An expression has the type `Never` exactly when nothing after it can run.
- `Error` never appears without an error having been reported.

## Algorithms

**Inference** is union-find. A variable starts as unknown, as "some integer" for `42`, or as "some float"
for `4.2`. Making two types equal joins their variables, and looking one up shortens its path. This is
almost linear in the size of the body. At the end, open numbers become `i32` and `f64`. A variable that
nothing decided is E0304.

**Checking** walks the body once. The type needed at a place is passed down into blocks and `if`, so an
error points at the value inside, not at the whole block.

**Later checks.** Some rules need the final type: whether an operator works on it, whether a conversion is
allowed, and whether a number fits. They are collected during the walk and checked at the end.

## Rules

| Operators | Work on |
|---|---|
| `+` `-` `*` `/` `%`, and `<` `<=` `>` `>=` | numbers |
| `-x` | signed numbers |
| `&` `\|` `^` `!` | integers and `bool` |
| `<<` `>>` | integers; the right side can be any integer type |
| `==` `!=` | numbers and `bool` |

- `as` converts between number types, from `bool` to an integer, and from any type to itself.
- A number written directly before `as` takes the new type from the start: `3000000000 as u32` is fine, and
  `300 as u8` is an error. A negative number converted to an unsigned type is different: `-1 as u8`
  converts an `i32` and gives 255.
- Everything else keeps its own type and is then converted, as in Rust. In `let n = 300; n as u8`, `n` stays
  an `i32`, and in `(1 << 40) as u64`, the shift is calculated as an `i32` and is too far.
- The range of a number is checked together with a `-` in front of it, so `-128i8` is fine.

## Example

```crust
fn f(small: u8) -> bool {
    let limit = 10;
    small < limit
}
```

`limit` starts as "some integer". The comparison makes it equal to `small`, so it is a `u8`, and 10 is
checked against the range of `u8` at the end.
