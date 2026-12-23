# HIR, the high-level representation (`crust_hir`)

## Purpose

The program with every name replaced by what it refers to, and with convenience syntax replaced by a few
basic forms. It is still a tree and still close to the source, which suits type checking and good errors.

## Data structures

| Type | What it is |
|---|---|
| `Program` | Every function, indexed by `FnId`, and which one is `main`. |
| `Function` | Name, parameters, return type and body. `extern` functions have no body. |
| `Body` | One function's variables and expressions, each in its own array. |
| `Expr`, `ExprId` | An expression, and its index in the body. Expressions refer to each other by id. |
| `TypeRef`, `TypeRefId` | A type written in the source, and its index in `Program::types`. Those inside a type come before it. |
| `Local`, `LocalId` | A variable or parameter. Parameters come first. |
| `FloatValue` | A number with a decimal point, already rounded for `f32` and for `f64`. |

Statements are expressions too: a `let` is `ExprKind::Let`, and a `;` moves an expression into `stmts`.

## What lowering changes

| Source | HIR |
|---|---|
| `while c { … }` | `loop { if c { … } else { break; } }` |
| `a && b` | `if a { b } else { false }` |
| `a \|\| b` | `if a { true } else { b }` |
| `if a { … } else if b { … }` | `if a { … } else { if b { … } }` |
| `1f32` | the float `1.0f32` |

It also reports two mistakes: `break` or `continue` outside the body of a loop (E0203), and assigning to
something other than a place (E0100). A place is a variable, `*p` or `p[i]`. A `break` in the condition of a `while` belongs to no loop.

## Invariants

`verify` checks these after lowering, in debug builds of the compiler and in every test:

- Every id refers to something that exists.
- Every expression has exactly one parent. The root of the body has none.
- `Break` and `Continue` are inside a `Loop`.
- The left side of an assignment is a `Local`, `Deref` or `Index`, or an `Error` that was already reported.

Also, the branches of an `If` are blocks, except when it stands for `&&` or `||`.

## Algorithms

Lowering is one walk over the syntax tree. It takes time proportional to the tree, and children always
come before their parent in the array.

## Printer

`crust check --dump=hir` prints a form close to the source:

- Parentheses appear only where operators need them.
- The last line of a block has no `;` when it is the value of the block.
- When a function has two variables called `x`, the second is printed as `x#2`.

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
