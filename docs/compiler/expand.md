# Expansion (`crust_expand`)

## Purpose

Replaces macro calls and code behind `#[cfg]` with the code they stand for, before any name is looked up.
Neither exists yet, so this stage passes the file through. It is already in place so that every span can
say which macro call produced it.

## Data structures

| Type | What it is |
|---|---|
| `Expansion` | One macro call that was replaced: where it was, and the call whose result contained it. |
| `Expansions` | All of them, from every file. |

## Invariants

- Entry 0 of `Expansions` is `None` and belongs to `ExpansionId::ROOT`, the code that no macro produced.
- Following `parent` from any expansion ends at the root.

## Algorithms

None yet. The file is moved, not copied.

## Example

`fn main() { }` comes out unchanged, and `Expansions` still has one entry.
