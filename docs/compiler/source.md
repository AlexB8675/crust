# Sources (`crust_source`)

## Purpose

Holds what every stage shares: the text of the source files, positions in them, names, and typed ids.
It knows nothing about the language.

## Data structures

| Type | What it is |
|---|---|
| `SourceMap` | Every file's path, text and line starts. A `FileId` names a file. |
| `Span` | A range of bytes in one file, plus the macro call that produced the code (`ExpansionId`). |
| `Location` | A line and column as people count them: from 1, in characters. |
| `Interner`, `Symbol` | Each name is stored once. A `Symbol` is its number. Files are lexed side by side with an interner for each, and `absorb` joins these. |
| `Ident` | A `Symbol` and the `Span` where it was written. |
| `IdVec<I, T>` | A vector indexed by its own id type, defined with `define_id!`. |

## Invariants

- A byte-order mark is dropped when a file is added, so offset 0 is the first real character.
- Offsets and ids are 32-bit. A file must be smaller than 4 GB.
- Spans start and end between characters, never inside one.
- `ExpansionId::ROOT` means the code was written directly in a file. Macros will add others.
- An id only has meaning for the `IdVec` that returned it. Ids of different types can't be mixed.

## Algorithms

- **Line and column:** `SourceMap::add` records where each line starts, once, in time proportional to
  the file. `location` then does a binary search over the lines and counts the characters before the
  position on that line. It is only called when an error is printed.
- **Names:** a hash lookup per name. Comparing two names afterwards compares two numbers.

## Example

For the text `ab⏎⇥é x`, the `x` is at offset 7. Line 2 starts at offset 3, and three characters come
before the `x` on that line, so its location is line 2, column 4.
