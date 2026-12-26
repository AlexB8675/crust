# HIR, the high-level representation (`crust_hir`)

## Purpose

The program with every name replaced by what it refers to, and with convenience syntax replaced by a few
basic forms. It is still a tree and still close to the source, which suits type checking and good errors.

## Data structures

| Type | What it is |
|---|---|
| `Program` | Every function, struct, enum, constant and global variable of all modules, indexed by its id, and which function is `main`. It also has the tree of modules, the names of types in each module, and what couldn't be read, for the messages of the type checker. |
| `Global` | A constant or a global variable, with its type and a `Body` for its value. |
| `Length`, `LengthId` | The length of an array: a number that is written out, or the number of a `Body` in `Program::lengths` that calculates it. |
| `Adt`, `Variant`, `Field` | A struct or an enum. A struct has one variant, which has the fields. |
| `Function` | Name, module, whether it is `pub`, the type it belongs to, parameters, return type and body. `extern` functions have no body. `self` is an ordinary first parameter. |
| `Param` | Name and type of a parameter, and where its `restrict` is, if it has one. |
| `Body` | The module it is in, and the variables and expressions of one function or one constant value, each in its own array. |
| `Expr`, `ExprId` | An expression, and its index in the body. Expressions refer to each other by id. |
| `Pattern` | What a value is compared with, and the variables it defines. Variants and fields are numbers already. |
| `Arm` | A pattern, a condition or none, and the expression that runs. |
| `TypeRef`, `TypeRefId` | A type written in the source, and its index in `Program::types`. Those inside a type come before it. Functions are lowered side by side and number their types from the same start, so `merge.rs` shifts the numbers when it joins them. |
| `Local`, `LocalId` | A variable or parameter. Parameters come first. |
| `FloatValue` | A number with a decimal point, already rounded for `f32` and for `f64`. |

Statements are expressions too: a `let` is `ExprKind::Let` with a pattern, and a `;` moves an expression into `stmts`.

## What lowering changes

| Source | HIR |
|---|---|
| `while c { … }` | `loop { if c { … } else { break; } }`, marked as `LoopSource::While` |
| `if let p = v { … } else { … }` | `match v { p => { … }, _ => { … } }`, marked as `MatchSource::IfLet`. Without `else`, there is only one arm, and nothing happens if it doesn't fit. |
| `while let p = v { … }` | `loop { if let p = v { … } else { break; } }` |
| `for i in a..b { … }` | `For`, with `ForValues::Range`. It stays a loop of its own, since its counter can't overflow and needs no check. A `while` can't say that. |
| `for x in s { … }` | `For`, with `ForValues::Each`. What `s` is gets clear only with its type. |
| `'rows: loop { … break 'rows; … }` | Every loop has a `LoopId`, and `break` and `continue` have that of their loop. The labels are gone. |
| `a && b` | `if a { b } else { false }` |
| `a \|\| b` | `if a { true } else { b }` |
| `if a { … } else if b { … }` | `if a { … } else { if b { … } }` |
| `1f32` | the float `1.0f32` |
| `P { y: 1, x: 2 }`, `Meters(1.5)` | `Construct`, with the number of each field, in the order of the source |
| `P { x }` | `P { x: x }` |
| `V::Number(1.5)`, `V::Null` | `Construct`, with the number of the variant too |
| `Self` | the type of the `impl` block |
| `*const self`, `restrict *self` | a parameter called `self` with the type `*const Self`, or `*Self` and a `restrict` |
| `&a[1..3]` | `Slice`, with the array and both ends. A missing end stays missing. |
| `[0; 1000]`, `[0; N * 2]` | `Repeat`, with its `Length` |

It also reports mistakes that need no types:

- `break` or `continue` outside of all loops (E0203). In the condition of a `while` they need a label, because it isn't
  clear which loop is meant. The label can be that of the `while` itself.
- A label that no loop around it has (E0213). If several have it, the innermost one counts.
- `break` with a value in a `while` or a `for` (E0324). The value stays in the tree, so that mistakes in it are found
  too, and the loop gets an unknown value, so that nothing says that one is missing.
- A range that has no first number or no end (E0100), and one that isn't in a `for` or an index.
- Assigning to something other than a place (E0100). A place is a variable, also a global one, `*p`, `p[i]` or
  `a.b`.
- A `let` without a value whose name is that of a struct without fields, so that it isn't a variable (E0100).
- A range anywhere but in `&a[1..3]` (E0100). `a[1..3]` alone would be several values without a fixed size.
- A struct, a variant or a pattern for one with a field that is missing or given twice (E0314) or that doesn't exist
  (E0311), or with the wrong number of values (E0301).
- A field in one of these that is private (E0207). Fields after a `.` need types, so the type checker looks at those.

A broken pattern becomes `PatternKind::Error`. It keeps the patterns inside it, so that the variables in it still get
types.

What `a.b`, `a.b()` and `Point::new` refer to depends on types, so those stay names until type checking.

## Invariants

`verify` checks these after lowering, in debug builds of the compiler and in every test:

- Every id refers to something that exists. Fields are listed once each, and all of them, in a `Construct`.
- Every expression has exactly one parent. The root of the body has none.
- An `Or` pattern has at least two alternatives, and patterns compare only with literals and constants.
- `Break` and `Continue` are inside the body of the `Loop` or `For` that they name. What a `For` goes through isn't in
  its body. No two loops of a function have the same `LoopId`.
- A `Break` has a value only if its loop was written as `loop`.
- The left side of an assignment is a `Local`, `Static`, `Deref`, `Index` or `Field`, or an `Error` that was already
  reported.
- The body of a constant value has no parameters.

Also, the branches of an `If` are blocks, except when it stands for `&&` or `||`.

## Algorithms

Lowering is one walk over the syntax tree. It takes time proportional to the tree, and children always
come before their parent in the array.

## Printer

`crust check --dump=hir` prints a form close to the source:

- Parentheses appear only where operators need them.
- The last line of a block has no `;` when it is the value of the block.
- When a function has two variables called `x`, the second is printed as `x#2`.
- A loop that is left or repeated from inside another one gets its number as a label: `'0: loop { … break '0; … }`.

## Example

```crust
fn count(limit: i32) -> i32 {
    let mut n = 0;
    while n < limit && n != 7 { n += 1; }
    n
}
```

```
fn count(limit: i32) -> i32 {
    let mut n = 0;
    loop {
        if (if n < limit { n != 7 } else { false }) {
            n += 1;
        } else {
            break;
        }
    }
    n
}
```
