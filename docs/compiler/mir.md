# MIR, the mid-level representation (`crust_mir`)

## Purpose

Every function as simple steps in blocks that jump to each other, and the value of every constant and global
variable. There are no nested expressions, and every check that can fail is written out. Analyses that follow the
flow of a program run here, and it is what code generation reads.

## Data structures

| Type | What it is |
|---|---|
| `Function` | The signature and the body of a function, and its path, which no other function has: `viewer::shapes::Circle::area`. |
| `Global`, `GlobalId` | A constant or a global variable, with its type and its value as a `ConstValue`. |
| `Body` | The slots, blocks and scopes of one function. |
| `Slot` | The memory for one value. `_0` is the return value, then come the parameters, the variables and the temporaries. |
| `Block` | Statements that run in order, and a terminator. `bb0` is where the function starts. |
| `Scope` | A part of the source where the same variables have a meaning. It only matters for debuggers. |
| `Place` | Memory that can be read, written or pointed to: a slot, or what some steps lead to from there. The steps of all places are in one list in the `Body`, so a `Place` is small and can be copied. |
| `Projection` | One of these steps. `Deref` goes to what a pointer points to, `Field` to a field of a struct or tuple, `VariantField` to one of an enum that is this variant, `Element` to a value of an array with a known number, and `Index` to the one whose number is in a slot. |
| `Statement` | `Assign` stores an `Rvalue` in a place. `SetVariant` makes an enum a certain variant. `Declare`, `Read` and `Change` mark what the source does to a variable, for the checks below. |
| `Operand` | The value in a place, or a constant. |
| `Rvalue` | One computation on operands. It never fails and has no effects. |
| `Terminator` | What happens at the end of a block: jump, choose with `if` or `switch`, call, check, return, or panic. |
| `PanicKind` | Why a check failed. Some messages have numbers in them, which are operands. |
| `Origin`, `Origins` | From which parameters the pointers in a function can have come, for `restrict`. |
| `Summary`, `Summaries` | What a caller has to know about how a function uses pointers. |

## Invariants

`verify` checks these after `build` and after `simplify`, in debug builds of the compiler and in every test:

- Every slot, block, function and global that is mentioned exists.
- The value of every global fits its type.
- `_0` and the parameters have the types in the signature.
- Every step of a place fits the type it starts from: only pointers are followed, and only to fields and values that
  exist. An `Index` is a `usize`.
- The result of a call goes to a slot or a part of one, never through a pointer.
- A temporary slot that is an argument as a whole is read nowhere else. The function that is called may use that
  memory as its own.
- A stored value has the type of its place, except that a `*T` may be stored as a `*const T` and the other way
  round, which also goes for slices. The address of an array is also one of its first value. Both sides of an
  operator have the same type, shift amounts included.
- Constants fit their type.
- `if` and `assert` use a `bool`, and calls pass the right arguments.
- A `switch` is on a whole number, a `char` or a `bool`, and has each case once.
- Every scope comes after the one around it, and the first one, the function, has none around it.

Integer operators in an `Rvalue` always wrap. Where the language wants a panic, an `assert` comes first. Shifting too
far has no result at all, so something always comes before it that rules it out. Dividing by zero, dividing the smallest
number by -1, and using a value that an array or a slice doesn't have are undefined, and release builds don't check for
them.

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
  `loop { … }` or `while true { … }` without a `break`. If a condition is a constant, only the branch that runs is built,
  so `let x: i32; if true { x = 1; }` gives `x` a value. Rust looks at both branches there, and
  also at the arms below an `if` in a `match` that never finishes, as in `_ if return => …`.
- **Loops** remember where their next round starts, where they end, and where their value goes. `break 5` writes the
  value there and jumps to the end, so no loop needs a variable for its result.
- **`for i in a..b`** has a counter of its own, so `i` can change without changing the next round. Both ends are read
  before the first round, and copied if the body could change them:

```text
a..b                                        a..=b

    counter = a                                 counter = a
test:                                           if counter <= b -> round else exit
    if counter < b -> round else exit       round:
round:                                          i = counter
    i = counter                                 …
    …                                       step:
step:                                           if counter == b -> exit else next
    counter = next(counter)                 next:
    goto test                                   counter = next(counter)
exit:                                           goto round
                                            exit:
```

  `continue` goes to `step`. `next` is an addition that never overflows: in both loops, the counter is below `b` there.
  So `0..=255u8` has 256 rounds, needs no check in any build, and LLVM may rely on it. LLVM mostly finds this out by
  itself: in four loops with `i / 64` and `i % 64`, the promise made no difference.
- **`for x in s`** is `a..b` with a `usize` from 0 to the length. The pointer to the first value and the length are read
  before the first round, so nothing in the loop can change them. Each round starts with `offset(first, counter)`, which
  needs no check. For an array, the pattern looks at `array[counter]` instead, and copies only the parts that it names.
- **An array by value** must stay as it was before the loop. So it is copied if the loop has an assignment or a call,
  and the array is `mut`, has its address taken or is behind a pointer. LLVM nearly always removes the copy of a local
  array. Behind a pointer it often can't, and `for &x in &p.numbers` is up to three times faster than
  `for x in p.numbers` for thousands of numbers.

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

### Constants and global variables

| Source | MIR |
|---|---|
| `N`, for `const N: i32 = 5;` | `5_i32` |
| `LIST[i]`, for `const LIST: [i32; 3] = …;` | `_2 = &LIST`, then the place `(*_2)[_1]` |
| `COUNT += 1`, for `static mut COUNT: i32` | `_1 = &COUNT`, `(*_1) = (*_1) + 1_i32` |

A constant that is a number, a `bool`, a `char` or a text is an operand like a literal, so an `if DEBUG` with
`const DEBUG: bool = false;` builds nothing. All others are in memory once, and so is every global variable.
`Rvalue::AddressOfGlobal` gives the address, and from there on it is like any other pointer. This way, nothing else in
the MIR has to know about globals: what is reached through a pointer can change with every call and every assignment.

A method with `*self` changes a copy of a constant.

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
complete, and so does everything behind a pointer. A `loop` always counts as such a value, since its `break`s can be
anywhere in its body. The same goes for the result of a function if the address of the
variable is taken anywhere: the function could read the variable while it writes the result.

Changing one field needs a value in all of them: `let mut p: P; p.x = 1;` is E0303.

### Enums and patterns

| Source | MIR |
|---|---|
| `v = V::Pair { a: 1, b: 2 }` | `(_1 as Pair).0 = 1`, `(_1 as Pair).1 = 2`, `variant(_1) = Pair` |
| `match v { … }` on an enum | `_2 = variant(_1)`, `switch _2 { 0 -> bb1, 1 -> bb2, else bb3 }` |
| `v == w` with enums | `_3 = variant(_1)`, `_4 = variant(_2)`, `_3 == _4` |
| `v as u8` with an enum | `_2 = variant(_1)`, `_2 as u8` |
| `1 \| 2 => …`, `5..=9 => …` | cases of a `switch` |
| `0..=1000 => …`, or any range of more than 64 values | two comparisons and an `if` |
| `1.5 => …`, `"text" => …` | a comparison and an `if` |
| a name in a pattern | `_3 = (_1 as Pair).0`, or `_3 = &((*_1) as Pair).0` behind a pointer |

`build/matches.rs` turns the arms into rows of tests, one row for each alternative, and tries them from the top. The
first test of the first row decides where the program goes on. The rows below that test the same part of the value go
along, each to the one branch where it can still fit. The first row that could fit in several branches ends this: it
and those below it are tried when a branch has no row left. So each row is in one place, and the code grows no faster
than the source, although a value may be tested twice in rare cases.

- **The matched value** is calculated once. A variable, or a place behind a pointer, isn't copied: the tests look at
  it where it lies.
- **Alternatives inside a pattern** that define no variables share the cases of one `switch`. Others are tried one
  after the other, and go on in one block.
- **An arm with an `if`** has one row for each combination of alternatives with variables, because the condition is
  tried for each of them: `((x, _) | (_, x),) if x > 5` fits `((0, 9),)`. The condition itself is built once. More
  than 256 combinations are E0105. Without variables, the condition runs at most once, since it would be the same
  one again. (Rust runs it for each alternative.)
- **A condition that could change the matched value**, by an assignment or a call, makes everything known before it
  worthless. The rows below are then tested from the start, but never those above. If the value has become one that
  they don't cover, the program panics with `the matched value changed during the match`, except in a release build.
- **Values that don't exist**, such as an unknown variant, lead to a block that ends with `unreachable`.

### Arrays, slices and text

| Source | MIR |
|---|---|
| `a[2]` | the place `_1[2]`, without a check if the array has that many values |
| `a[i]` | a check that `_2 < 3`, then the place `_1[_2]` |
| `s[i]`, with a slice `s` | a check that `_2 < len(_1)`, `_5 = pointer(_1)`, `_6 = offset(_5, _2)`, then the place `(*_6)` |
| `&s[a..b]` | checks that `a <= b` and `b <= len(_1)`, then `slice(offset(pointer(_1), a), b - a)` |
| `&p[a..b]`, with a pointer `p` | only the first of these checks |
| `&t[a..b]`, with a text `t` | also `is_char_start` for both ends |
| `[1, 2]` | `_1[0] = 1`, `_1[1] = 2` |
| `[x; 100]` | `_1 = [_2; 100]` |
| `t == u` on text | `text_equal(_1, _2)` |
| `read(&a)`, where a slice is needed | `_2 = &_1`, `_3 = slice(_2, 3)`, `read(_3)` |
| `panic!("no")` | `panic "no"`, and nothing after it |

Release builds have none of these checks.

An array is built in place like a struct, with the same exception for a variable that already exists. `a[i] = x`
needs a value in all of `a`, because nobody knows which ones have one.

The index is worked out after what leads to the array, and before the value is read. A later part of the
expression can change neither: in `a[i] + { i = 9; 0 }`, the old `i` counts, and in `p[{ p = q; 1 }]` the old `p`. So
an index that is in a variable that can change is copied first, and so is the last pointer on the way.

### Checks

| Operation | Debug and dev builds | Release build |
|---|---|---|
| `+` `-` `*` on integers | panics if the result doesn't fit | wraps |
| `-x` on integers | panics for the smallest value | wraps |
| `<<` `>>` | panics if the amount is not below the width | uses the low bits of the amount |
| `/` `%` on integers | panics for 0, and for the smallest value by -1 | [undefined](../undefined/release-builds.md) then |
| `a[i]` on arrays and slices | panics if there is no such value | undefined then |
| `&a[m..n]`, also on a pointer | panics if `m > n`, or if `n` is larger than the length, which a pointer doesn't have | undefined then |
| `&t[m..n]` on text | also panics if an end is inside a character | undefined then |
| `match`, with a condition that may change the matched value | panics if no arm covers the new value | undefined then |

Checks that a constant makes unnecessary are left out: `n / 2` has none.

A value that nobody uses isn't computed, but its checks stay: `7 / a;` still panics when `a` is 0.

### Scopes

Every slot, statement and terminator knows its scope, so that debuggers can show the variables that have a meaning at
each step. A `let` opens a scope that ends with the block around it, and so does every arm of a `match` whose pattern
has variables. Two variables with the same name are therefore never in the same scope:

```crust
fn f(n: i32) -> i32 {   // the function has scope 0, with `n`
    let x = n;          // scope 1 starts here
    let x = x + 1;      // scope 2 in 1: the first `x` can't be seen from here on
    x
}                       // both end
```

The value of a `let` still belongs to the scope before it. The return at the end of a function belongs to its last
scope, so that debuggers show all variables at the closing brace. Blocks are in the order of the source, so the code
of each scope is in one piece. Only an optimizer moves it apart.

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

## Origins

A `restrict` parameter promises to be the only way to its memory. LLVM can be told so only if it can't confuse this
pointer with others, which depends on what happens to it. `origins.rs` finds that out for a whole function at once,
whatever the order of its statements. An `Origin` is a set of parameters that a pointer can come from, and whether it can
also come from `elsewhere`: from memory, a number, a variable, or a global variable.

Every slot has one origin for all pointers in it, and all other memory has one together. A parameter starts with
itself, and memory with `elsewhere`. Then the pointers spread:

| Statement | Pointers get from … to … |
|---|---|
| a copy, `p + n`, `&p[a..b]`, a conversion to another pointer | the operand to the target |
| `&(*p).field` | the slot of `p` to the target |
| `x = (*p).next` | memory to `x` |
| `(*p).next = x` | `x` to memory |
| `&x` | `x` to memory and back, and the target gets `elsewhere` |
| a pointer to a number, `p - q`, a number to a pointer | the operands to memory, memory to the target |
| a call | arguments to memory if they can escape, and to the result if they can be in it. Memory always gets to the result. |

A `Summary` has the result for a whole function, also for those that call it: which parameters can be in what it
returns, and which *escape*. There are two ways to escape:

- **It gets to memory.** From there it can come back out of every load and every call. It can also become a number,
  even without a conversion in this function: somebody else may have converted a pointer to this memory, so that its
  bytes are read as something else. LLVM takes equal numbers for the same one, whatever pointers they were made from.
- **It is compared** with `==`, `<` and so on. Where two pointers are equal, LLVM may use one in place of the other. If
  both sides surely come from the same parameter, that does no harm. So the end of a loop such as `while p != end` can
  be calculated from `p`. A parameter that isn't a pointer itself, such as a struct, can hold several ones, and comparing
  two of these counts as comparing different pointers.

Nothing is known about functions from C, so all of their parameters escape.

For example, in `fn f(p: *N, q: *N, r: *i32) -> bool { q.next = p; r == &q.next.value }`, `p` escapes because it gets to
memory, and `r` because it is compared with a pointer that comes out of memory. `q` doesn't.

## Algorithms

Building is one walk over the HIR. Whether an expression contains an assignment is worked out for all of
them in one pass beforehand. Simplifying and verifying visit each block a fixed number of times. All of
this takes time proportional to the function. No function needs another one for any of these steps, so each step runs
through all functions on many threads.

The initialization check starts where the variables are declared, and always continues with the earliest open block
in reverse postorder. Without loops it visits each block once; a loop body is visited again only while something
changes. The sets have one bit for each variable declared without a value. A function with more than 1,024 of them
is checked in several rounds, so that the sets stay small however long the function is.

Origins spread along the edges between slots until nothing changes. A slot is looked at again only when its origin has
grown, and copies form chains, so this takes a few passes. The summaries start empty, callees first, and a function is
looked at again when the summary of one that it calls has grown. That also settles functions that call each other.
Sets have room for 1,024 parameters. Those after the 1,023rd share a number: if one of them escapes, all do.
`--ignore-restrict` leaves all of this out.

## Printers

`crust check --dump=mir` prints the text form below. Behind the name of a variable is its scope, such as `x, scope 2
in 1`, unless that is the whole function. `--dump=mir-graph` prints the same blocks as a graph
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
