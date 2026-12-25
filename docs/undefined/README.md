# Undefined behaviour

Crust trusts you in a few places where checking would cost too much. If a program breaks one of these rules, it has
*undefined behaviour*: the optimizer has relied on the rule, so anything can happen, also before the mistake or in
another part of the program. Often a debug build seems to work and an optimized build doesn't.

This list is complete. Everything else is defined: if a result is wrong without any of these, it is a mistake in the
compiler.

1. [Breaking the promise of a `restrict`](restrict.md)
2. [Using memory that isn't there](invalid-pointers.md): dangling, out of bounds, misaligned, or freed twice
3. [Mistakes that release builds don't check](release-builds.md): an index out of range, dividing by zero, and a few
   others
4. [Null pointers](null-pointers.md)
5. [Reading uninitialized memory](uninitialized-memory.md)
6. [Values that a type doesn't have](invalid-values.md)
7. [Changing constants and literals](constant-memory.md)
8. [Data races](data-races.md)
9. [Breaking the conditions of an `_unchecked` function](unchecked-functions.md)
10. [Wrong signatures for C functions](wrong-signatures.md)

What the pages say about release builds goes for dev builds too, except for the third one: a dev build stops at those
mistakes with a message.

Some pointers that are made from numbers go wrong in optimized builds without being on this list, because LLVM gets them
wrong. C compilers have the same problem.

- Something was added to the address of one variable, but the result leads to another one:
  `(&a as usize + distance) as *i32`, with the distance to `b`.
- The number is the address of a local variable by chance, because the program guessed it, and the two are compared as
  pointers.

What is *not* on it, unlike in C: overflowing numbers, shifting too far, loops without an end, converting a large `f64`
to an `i32`, pointers that lead to the same memory, and reading memory as another type.
