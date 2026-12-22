# MIR, the mid-level representation (`crust_mir`)

## Purpose

Every function as simple steps in blocks that jump to each other. There are no nested expressions, and
every check that can fail is written out. Analyses that follow the flow of a program run here, and it is
what code generation reads.

## Data structures

| Type | What it is |
|---|---|
| `Body` | The slots and blocks of one function. |
| `Slot` | A place that holds one value. `_0` is the return value, then come the parameters, the variables and the temporaries. |
| `Block` | Statements that run in order, and a terminator. `bb0` is where the function starts. |
| `Statement` | `Assign` stores an `Rvalue` in a slot. `Declare` marks where a `let` inside a loop runs. |
| `Operand` | A slot or a constant. |
| `Rvalue` | One computation on operands. It never fails and has no effects. |
| `Terminator` | What happens at the end of a block: jump, choose, call, check, or return. |

## Invariants

`verify` checks these after `build` and after `simplify`, in debug builds of the compiler and in every test:

- Every slot, block and function that is mentioned exists.
- `_0` and the parameters have the types in the signature.
- The value stored in a slot has the type of the slot. Both sides of an operator have the same type, shift
  amounts included.
- Constants fit their type.
- `if` and `assert` use a `bool`, and calls pass the right arguments.

Integer operators in an `Rvalue` always wrap. Where the language wants a panic, an `assert` comes first.
Dividing by zero and shifting too far have no result at all, so a check always comes before them.

## Building

`expr_into(target, expr)` runs an expression and writes its value straight to where it belongs, and
`operand(expr)` runs one and returns its value. Together they need few temporary slots.

- **Order.** Operands run from left to right. If a later operand assigns to a variable, the earlier value
  is copied first: in `x + { x = 2; x }`, the left side is the old `x`. In an assignment, the right side
  runs before the variable is read.
- **Conditions** with `&&`, `||` and `!` become jumps, without storing a `bool`.
- **Code that can't be reached** isn't built: after `return`, `break` and `continue`, and after
  `while true { … }` without a `break`.

### Checks

| Operation | Debug build | Release build |
|---|---|---|
| `+` `-` `*` on integers | panics if the result doesn't fit | wraps |
| `-x` on integers | panics for the smallest value | wraps |
| `<<` `>>` | panics if the amount is not below the width | uses the low bits of the amount |
| `/` `%` on integers | panics for 0, and for the smallest value by -1 | the same |

Checks that a constant makes unnecessary are left out: `n / 2` has none.

## Simplifying

`simplify` makes jumps skip blocks that only jump on, joins blocks that always run one after the other,
and drops blocks that nothing reaches.

## Algorithms

Building is one walk over the HIR. Whether an expression contains an assignment is worked out for all of
them in one pass beforehand. Simplifying and verifying visit each block a fixed number of times. All of it
takes time proportional to the function.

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
