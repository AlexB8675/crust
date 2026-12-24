# Undefined behaviour

Crust trusts you in a few places where checking would cost too much. If a program breaks one of these rules, it has
*undefined behaviour*: the optimizer has relied on the rule, so anything can happen, also before the mistake or in
another part of the program. Often a debug build seems to work and a release build doesn't.

This list is complete. Everything else is defined: if a result is wrong without any of these, it is a mistake in the
compiler.

1. [Breaking the aliasing rule](aliasing.md)
2. [Using memory that isn't there](invalid-pointers.md): dangling, out of bounds, misaligned, or freed twice
3. [Null pointers](null-pointers.md)
4. [Reading uninitialized memory](uninitialized-memory.md)
5. [Values that a type doesn't have](invalid-values.md)
6. [Changing constants and literals](constant-memory.md)
7. [Data races](data-races.md)
8. [Breaking the conditions of an `_unchecked` function](unchecked-functions.md)
9. [Wrong signatures for C functions](wrong-signatures.md)

What is *not* on it, unlike in C: overflowing numbers, dividing by zero, shifting too far, an index out of range,
loops without an end, converting a large `f64` to an `i32`, and reading memory as another type.
