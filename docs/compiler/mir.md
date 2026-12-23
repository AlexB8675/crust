# MIR, the mid-level representation (`crust_mir`)

## Purpose

Every function as simple steps in blocks that jump to each other. There are no nested expressions, and
every check that can fail is written out. Analyses that follow the flow of a program run here, and it is
what code generation reads.

## Data structures

| Type | What it is |
|---|---|
| `Body` | The slots and blocks of one function. |
| `Slot` | The memory for one value. `_0` is the return value, then come the parameters, the variables and the temporaries. |
| `Block` | Statements that run in order, and a terminator. `bb0` is where the function starts. |
| `Place` | Memory that can be read, written or pointed to: a slot, or what some steps lead to from there. The steps of all places are in one list in the `Body`, so a `Place` is small and can be copied. |
| `Projection` | One of these steps. `Deref` goes to what a pointer points to, and `Field` to a field of a struct or tuple. |
| `Statement` | `Assign` stores an `Rvalue` in a place. `Declare`, `Read` and `Change` mark what the source does to a variable, for the checks below. |
| `Operand` | The value in a place, or a constant. |
| `Rvalue` | One computation on operands. It never fails and has no effects. |
| `Terminator` | What happens at the end of a block: jump, choose, call, check, or return. |

## Invariants

`verify` checks these after `build` and after `simplify`, in debug builds of the compiler and in every test:

- Every slot, block and function that is mentioned exists.
- `_0` and the parameters have the types in the signature.
- Every step of a place fits the type it starts from: only pointers are followed, and only fields that exist.
- The result of a call goes to a slot or a part of one, never through a pointer.
- A temporary slot that is an argument as a whole is read nowhere else. The function that is called may use that
  memory as its own.
- A stored value has the type of its place, except that a `*T` may be stored as a `*const T` and the other way
  round. Both sides of an operator have the same type, shift
  amounts included.
- Constants fit their type.
- `if` and `assert` use a `bool`, and calls pass the right arguments.

Integer operators in an `Rvalue` always wrap. Where the language wants a panic, an `assert` comes first.
Dividing by zero and shifting too far have no result at all, so a check always comes before them.

## Building

`expr_into(target, expr)` runs an expression and writes its value straight to where it belongs, and
`operand(expr)` runs one and returns its value. Together they need few temporary slots.

- **Order.** Operands run from left to right. Reading memory can wait until the value is needed, unless a later
  operand might change it: in `x + { x = 2; x }`, the left side is the old `x`, so it is copied first. An
  expression might change memory if it contains an assignment or a call. That matters for everything reached
  through a pointer, and for variables that are `mut` or whose address is taken.
- **Assignments.** The right side runs first, then what leads to the place on the left, as in `*next() = value();`.
- **Conditions** with `&&`, `||` and `!` become jumps, without storing a `bool`.
- **Code that can't be reached** isn't built: after `return`, `break` and `continue`, and after
  `while true { … }` without a `break`.

### Pointers

| Source | MIR |
|---|---|
| `*p` | the place `(*_1)` |
| `p[i]` | `_3 = offset(_1, _2)`, then the place `(*_3)` |
| `p + n`, `p - n` | `offset(_1, _2)`, with `-n` for the second |
| `p - q` | `distance(_1, _2)` |
| `&x` | `&_1` |
| `&*p` | `_1`: it is `p` again |
| `&(a + b)` | `&_3`, where `_3` is a temporary slot with the value |

### Structs, tuples and methods

| Source | MIR |
|---|---|
| `p.y` | the place `_1.1` |
| `q.y`, with a pointer `q` | the place `(*_1).1` |
| `let p = P { x: a, y: b };` | `_3.0 = _1`, `_3.1 = _2` |
| `p.length()`, with `*const self` | `_2 = &_1`, `_3 = P::length(_2)` |
| `q.length()`, with a pointer `q` | `_3 = P::length(_1)` |

A new struct or tuple is built field by field where it belongs. That is wrong when the old value is still needed, as
in `p = P { x: p.y, y: p.x }`. So a variable that already exists gets such a value as a whole, after it is
complete, and so does everything behind a pointer. The same goes for the result of a function if the address of the
variable is taken anywhere: the function could read the variable while it writes the result.

Changing one field needs a value in all of them: `let mut p: P; p.x = 1;` is E0303.

### Checks

| Operation | Debug build | Release build |
|---|---|---|
| `+` `-` `*` on integers | panics if the result doesn't fit | wraps |
| `-x` on integers | panics for the smallest value | wraps |
| `<<` `>>` | panics if the amount is not below the width | uses the low bits of the amount |
| `/` `%` on integers | panics for 0, and for the smallest value by -1 | the same |

Checks that a constant makes unnecessary are left out: `n / 2` has none.

A value that nobody uses isn't computed, but its checks stay: `7 / a;` still panics when `a` is 0.

## Initialization and mutability

`check_initialized` runs right after building and reports two errors:

- **E0303**: a variable is read where it might not have a value.
- **E0307**: a variable without `mut` is assigned where it might already have one. Parameters always do.

A variable that gets its value in its `let` has one wherever it can be used, so only variables declared
without a value need an analysis. For those, the check follows every path through the function and keeps
two sets for each block: the variables that have a value on **every** path to it, and the ones that have a
value on **some** path. Where paths meet, the first set keeps what all of them agree on, and the second
takes everything. A read needs the variable in the first set, and an assignment to a variable without
`mut` needs it to be missing from the second. This is why

```crust
fn main() {
    let x: i32;
    while true { x = 1; }
}
```

is an error: the second time around, `x` already has a value.

The marks `Declare`, `Read` and `Change` say exactly where the source declares, uses and assigns a
variable. The stores alone don't: `x = if a { 1 } else { 2 }` is one assignment but two stores.

## Simplifying

`simplify` makes jumps skip blocks that only jump on, joins blocks that always run one after the other,
and drops blocks that nothing reaches. It also removes the marks, so it runs after the checks.

## Algorithms

Building is one walk over the HIR. Whether an expression contains an assignment is worked out for all of
them in one pass beforehand. Simplifying and verifying visit each block a fixed number of times. All of
this takes time proportional to the function.

The initialization check starts where the variables are declared, and always continues with the earliest open block
in reverse postorder. Without loops it visits each block once; a loop body is visited again only while something
changes. The sets have one bit for each variable declared without a value. A function with more than 1,024 of them
is checked in several rounds, so that the sets stay small however long the function is.

## Printers

`crust check --dump=mir` prints the text form below. `--dump=mir-graph` prints the same blocks as a graph
in the Graphviz language: `crust check FILE --dump=mir-graph | dot -Tsvg -o graph.svg`.

## Example

```crust
fn share(total: i32, people: i32) -> i32 {
    if people > 100 { return 0; }
    total / people
}
```

```
fn share(_1: i32, _2: i32) -> i32 {
    let _0: i32;  // return value
    let _1: i32;  // total
    let _2: i32;  // people
    let _3: bool;
    let _4: bool;
    let _5: bool;
    let _6: bool;
    let _7: bool;

    bb0: {
        _3 = _2 > 100_i32;
        if _3 -> bb1 else bb2;
    }

    bb1: {
        _0 = 0_i32;
        return;
    }

    bb2: {
        _4 = _2 == 0_i32;
        assert !_4, "division by zero" -> bb3;
    }

    bb3: {
        _5 = _1 == -2147483648_i32;
        _6 = _2 == -1_i32;
        _7 = _5 & _6;
        assert !_7, "overflow in division" -> bb4;
    }

    bb4: {
        _0 = _1 / _2;
        return;
    }
}
```
