# Type checking (`crust_typeck`)

## Purpose

Finds the type of every expression and variable, and checks that they fit together. Function signatures
are always written out, so each body is checked on its own. It also calculates everything that has to be known while
the program is compiled: constants, the first values of global variables, and the lengths of arrays.

## Data structures

| Type | What it is |
|---|---|
| `Type`, `TypeId`, `Types` | A type, its number, and the list that stores each type once. A type refers to its parts by their numbers, so comparing two types compares two numbers. Built-in types have the same numbers everywhere, such as `TypeId::BOOL`. |
| `Overlay` | The types that one function adds while it is checked. It reads the shared `Types` without changing them, so functions don't depend on each other. |
| `Signature` | The types of a function's parameters and result, and which parameters are `restrict`. |
| `Adt` | A struct or an enum, with the types of its fields. |
| `Member`, `Adjustment` | What the name after a `.` or `::` refers to, and what happens to the value before it: how many pointers are followed, and whether a method gets its address. |
| `Builtin` | A function that the language gives to arrays, slices or text: `len`, `as_ptr`, `as_bytes` and `get_unchecked`. |
| `Pattern` | A checked pattern: pointers that it follows by itself are written out, numbers have their value, and names that aren't needed any more are gone. |
| `Coverage` | What the search over the arms of a `match` found: a value that is missing, and which patterns some value gets to. |
| `Layout`, `Layouts` | The size and alignment of every type, where its fields are, how its values are passed around, and whether there are pointers in it. |
| `ConstValue` | A value that is known while the program is compiled. Arrays and structs share their parts, so copying one is quick, and `[0; 1000000]` is stored as one number. |
| `Address`, `Step` | The address of a global variable or of a part of it. Every step has the type it starts from, because `as` can change the type of the pointer. |
| `Global` | The type and the value of a constant or a global variable, and the type of its address. |
| `Tag` | What tells the variants of an enum apart: a number, or a pointer that can be null. |
| `Typed` | The result: all types, all signatures, and the types of each body. |
| `Inference` | The variables that stand for types that aren't known yet, and what is known about each. |
| `Expected` | The type needed somewhere, and why. The reason becomes the second marker of an error. |

## Two special types

- **`Never`** is the type of an expression that never finishes: `return`, `break`, `continue`, and a `loop` that no
  `break` leaves. It fits every type, so `if a { return 1; } else { 2 }` is an `i32`.
- **`Error`** is the type of something that has already been reported. It fits every type and turns off
  every check it takes part in, so one mistake gives one error.

## Invariants

- Without errors, every expression and variable has a type other than `Error`, and every constant has a value.
- An expression of the type `Never` never finishes. One with another type can be like that too: `{ return; 6 }` is an
  integer, and only `diverges` says that nothing after it runs.
- `Error` never appears without an error having been reported. In debug builds of the compiler, `verify` checks this
  after every program without errors: in the types of all fields, constants, global variables, signatures and bodies,
  and in the parts of these types. It also checks that only functions are called.
- Only an expression can have the type `Never`. It is never the type of a variable or a part of another type, because
  something like `[return]` or `let x = return;` gets a type variable there, which becomes `()`. `verify` checks this too.
- Without errors, the arms of every `match` cover all values, and the pattern of every `let` and `for` fits all of them.
- No type contains itself, and no type in the result contains a variable.
- No type is nested more than 2,000 levels deep, so later stages can walk through types recursively.
- For every slice type there is also the type of a pointer to its first value (`Types::pointer_in`). The MIR needs it.

## Algorithms

**Inference** is union-find. A variable starts as unknown, as "some integer" for `42`, or as "some float"
for `4.2`. Making two types equal joins their variables, and looking one up shortens its path. This is
almost linear in the size of the body. At the end, open numbers become `i32` and `f64`. A variable that
nothing decided is E0304.

Types with parts are made equal part by part: `(?a, *?b)` and `(i32, *u8)` decide both variables. If one part
doesn't fit, everything the attempt has changed is undone. Types can share parts, as in
`let b = (a, a); let c = (b, b);`, so every pair is looked at only once; as a tree, such a type would double
with each line. Nothing here is recursive, because `let b = &a; let c = &b;` can go on for as long as the file
does. A type that ends up too deep is E0105, once for each function.

**Loops.** The checker keeps a list of the loops around an expression, each with the type that its value needs and the
one that its `break`s have so far. They agree on a type like the arms of a `match`, and a `break` without a value counts
as `()`. A `loop` is `Never` if no `break` in it gets that far, as in `loop { }` and `loop { break return; }`. A
`while` or a `for` is always `()`, because it can end without a `break`.

- The value of a `break` can have another `break` for the same loop, as in `break { if c { break 1; } 2 }`. The inner one
  comes first, so what is known about the loop is read again after the value.
- A `loop` never finishes if it has no `break`. One whose value never arrives doesn't count, as in `break return`.

**Code that nothing reaches** is checked like all other code, as in Rust. `diverges` says whether the expression that is
checked now has a part that never finishes. It starts as false for every expression, so what comes before one can't
change its type: after `return;` too, `if c { } else { 5 }` is an error. What it decides is whether a block without a
value at the end may stand where one is needed, as in `{ return 1; }`.

**A value that never arrives** fits every place that says which type it needs: `let x: i32 = return 1;`, an argument, a
field, the last value of a block, a side of `&&` or `||`, an end of a range. But it can't be worked with. All other
operators, `&`, `[]`, `.`, calls, `for` and the pattern `&x` need a value, so there it is an error (E0305, E0311, E0309,
E0323 or E0304). So no operation has to know what comes out of a value without a type. Its patterns say which type it
would have, and must cover all values of it like any others: `let 1 = return;` is E0313. If they don't say it, there is
nothing to cover.

Rust has nearly the same rule. It also accepts `!return` and `&return`, and comparisons with such a value on the right
side, as in `n == return`, if the type on the left can be compared with only one type.

**Overlays.** The ids of an overlay start where the shared ones end. When a function is finished, `absorb` adds
its new types to the shared ones, in the order of the functions, and translates the ids. So the result is the
same in whatever order the functions were checked. That allows two rounds on many threads: the first finds the types
of all functions, the second goes through the finished functions and calculates what has to be known.

**Checking** walks the body once. The type needed at a place is passed down into blocks and `if`, so an
error points at the value inside, not at the whole block.

**Numbers of values.** In `p + n` and `p[n]`, `n` is a `usize` or an `isize`. If it is still "some integer" at
the end of the function, it becomes an `isize`. This happens before all other open numbers are decided.

**Types that contain themselves** would never end. A depth-first search over the fields of structs and enums finds
them (E0312). It doesn't look behind pointers, which always have the same size. The search also gives the order in
which layouts are worked out: each type after those inside it.

**Constants** can use others that come later, and they depend on types in both directions: `[u8; N]` needs the value
of `N`, and `const P: Point = …;` needs the fields of `Point`. So `order.rs` sorts all constants, types of global
variables, structs, enums and lengths with a depth-first search, and `constants.rs` works them out one after the
other. Whatever needs itself is E0310. The values of global variables come last. They can contain each other's
addresses, and for that only the types matter.

`evaluate.rs` calculates one value from its checked expressions. It uses 128-bit numbers and checks that each result
fits, so it finds the same mistakes as a program with all checks (`calculate.rs` has the arithmetic). Of an `if`,
`&&` or `||` with a known condition, it only looks at the part that runs. The same walk goes over every function, to
report calculations with known numbers that always fail (E0319). `tests/constants.rs` of the driver compares the
evaluator with programs, for thousands of random calculations.

**Coverage** is the algorithm from "Warnings for pattern matching" (Maranget, 2007), in `coverage.rs`. Every arm is a
row of tests on parts of the value. The first test of the first row splits the values into classes, such as one for
each variant or each range of numbers between which no test changes. Each class keeps the rows that can still fit, and
the search goes on there. If no row is left, a value is missing: the decisions on the way describe it. A row that is
never first with all of its tests passed is never reached.

The same rows are often left on many ways, so the search remembers the lists it has looked at. In theory, the work can
still double with each part of the value. After a million steps the search gives up: a `match` that isn't covered by
then needs an arm with `_` (E0313), and patterns that are never reached aren't reported.

**Overlap.** After everything else, `overlap.rs` looks at all calls of functions with a `restrict` parameter. It
describes the memory that each argument leads to as a variable and the steps from there: fields, constant indexes, and
pointers that are followed. For two arguments whose memory the function can change through at least one of them:

- If the steps of both are equal, or one has only more fields and indexes than the other, both lead to the same memory.
  That is an error (E0317) if one of the two is `restrict`.
- If one also follows a pointer, that pointer comes out of the other one's memory, and may lead back into it. That is
  a warning (W0002) if this argument itself is `restrict`. If only the other one is, there must be a value for the
  pointer to lead to: a value with one of the two types must be able to be inside one with the other type. A list has
  its elements elsewhere, so a pointer to one of them is fine beside a `restrict` for the list.

Indexes that aren't known are never reported, and neither are calls with another error. So the arguments of an E0317
surely lead to the same memory, but many mistakes stay unnoticed. Whether the function really changes this memory, and
which parts of it, isn't looked at.

**Later checks.** Some rules need the final type: whether an operator works on it, whether a conversion is
allowed, and whether a number fits. They are collected during the walk and checked at the end.

## Rules

| Operators | Work on |
|---|---|
| `*` `/` `%` | numbers |
| `+` `-` | numbers; a pointer and a number of values |
| `p - q` | pointers to the same type; the result is an `isize` |
| `<` `<=` `>` `>=` | numbers, `char`, and pointers to the same type |
| `-x` | signed numbers |
| `&` `\|` `^` `!` | integers and `bool` |
| `<<` `>>` | integers; the right side can be any integer type |
| `==` `!=` | numbers, `bool`, `char`, `str`, pointers to the same type, and enums without fields |
| `*p` | pointers |
| `a[n]` `&a[m..n]` | arrays, slices, pointers, and pointers to arrays; `&t[m..n]` also on `str` |

- `as` converts between number types, from `bool` to an integer, and from any type to itself. An enum without fields
  becomes any integer: the number of its variant, counted from 0. A number doesn't become an enum, because there may be
  no variant for it.
- A number written directly before `as` takes the new type from the start: `3000000000 as u32` is fine, and
  `300 as u8` is an error. A negative number converted to an unsigned type is different: `-1 as u8`
  converts an `i32` and gives 255.
- Everything else keeps its own type and is then converted, as in Rust. In `let n = 300; n as u8`, `n` stays
  an `i32`, and in `(1 << 40) as u64`, the shift is calculated as an `i32` and is too far.
- `as` also converts between pointers to any types, and between a pointer and a `usize`.
- A `char` becomes any integer type, and only a `u8` becomes a `char`, since not every larger number is one.
- `as` turns a slice into another one with the same values, as in `s as *[i32]` for a `*const [i32]`.
- The range of a number is checked together with a `-` in front of it, so `-128i8` is fine.

### Pointers

`&place` gives a pointer to a place, and what kind depends on how the place is reached:

| Place | `&place` |
|---|---|
| A variable with `mut` | `*T` |
| A variable without it, or a parameter | `*const T` |
| Something reached through pointers, such as `*p` or `p[i]` | like the last pointer on the way |
| A value that isn't in a variable, such as `a + 1` | `*const T` |

- **Changing something through a `*const T`** is E0315.
- **A `*T` becomes a `*const T`** by itself wherever one is needed. Only the outermost pointer does: a `**T` is no
  `**const T`, because someone could store a `*const T` through it and then change what that points to. If the
  two branches of an `if` differ only in this, the result is `*const T`. `convert.rs` has these rules.
- **Keeping the address of a temporary value** is E0316: in a `let`, an assignment, a `break` or a returned value, also
  through the last expression of a block, the branches of an `if` or a `match`, conversions, and `+` and `-`. Each use of
  a constant is such a value. A `let` with a pattern only keeps what its variables get, so `let &x = &1;` is fine, and
  `let (x, _) = &(1, 2);` isn't. This is looked at once the types are known, because they decide which variables get an
  address. Only what the source shows right there is followed: `let &x = &&1;` keeps an address, but what a variable,
  a call, an element of an array, or a pointer that was moved or converted leads to isn't known.
  Only the expression itself is looked at. In `for x in &[1, 2] { p = x; }`, the address was in a variable before, so
  nothing finds out that `p` leads nowhere after the loop. Using it is undefined, like any other pointer to memory that
  is gone.
- **A variable without a type yet** gets the type of the whole value assigned to it, not that of the first
  branch of an `if`. A suggestion in an error never decides a type: `could_unify` only tries.

### `restrict`

A `restrict` promises: if the memory that this parameter leads to changes while the function runs, it is only used
through this parameter. It has a meaning for pointers, slices, `str`, and enums that are one of these or null. On other
types it is an error (E0106), which `restrict.rs` reports. Declarations of C functions can have it too, for the checks of
overlapping arguments.

It is no part of the type. A struct that contains a pointer can't be `restrict`, whatever its layout is.

### Arrays, slices and text

| Type | What it is | `len()` | `as_ptr()` | `get_unchecked(n)` | `as_bytes()` |
|---|---|---|---|---|---|
| `[T; 3]` | the values themselves | yes | yes | yes | |
| `*[T]`, `*const [T]` | a pointer and a length | yes | yes | yes | |
| `str` | text in UTF-8 that can't change: a pointer and a length | in bytes | yes | | yes |

- **An index** is a `usize`. For a pointer it can also be negative, so there it is a `usize` or an `isize`.
- **`&a[m..n]`** is a `*[T]` if the values can be changed through `a`, like `&a[m]` would be, and otherwise a
  `*const [T]`. On a `str` it is a `str`. A pointer doesn't say how many values follow, so there the end is needed.
- **`text[n]`** is E0305: characters have different sizes, so there is no quick way to the one with number `n`.
  `text.as_bytes()[n]` is a byte.
- **A pointer to an array becomes a slice** where one is needed: `read(&a)` works for `fn read(s: *const [i32])`.
  Only the value itself does, not one inside a tuple or a struct. `BodyTypes::array_pointers` has these places with
  the type of the pointer, because the program really changes there: the slice gets a length.
- **The values in a new array** have the type that is needed there, or else that of the first one. `[]` needs a type
  from somewhere (E0304).

### Fields and methods

- `a.b` first follows all pointers from `a`, however many there are, and then looks for `b` in the type at the end.
  Pointers themselves have no members, so nothing can be hidden on the way.
- A method with `*self` or `*const self` gets the address of the value. For `*self`, the value must be one that can
  change (E0307, E0315). A value that is in no variable can: the method then changes a copy that nobody else sees.
- Changing a field needs a variable with `mut`, or a pointer without `const`, just like changing the whole value.
- A field or a method that is private in the module where it is used is E0207, once per function. Which module that is
  can only be said here, after the type of `a` is known. Help never mentions private members.
- Messages show the path of a type, as in `shapes::Circle`.
- Members are found with one hash lookup. `Point::length` can also be called like any other function, with the
  value as its first argument.

### Patterns

- **Any pattern but a name also fits a pointer** to such a value, however many pointers there are. Names inside it are
  then pointers to the parts, with `const` if the last pointer on the way has it. On a value, names are copies:
  `match v` never changes `v`, and `match &v` can.
- **`&name`** fits a pointer and copies what it leads to: `Point { x: &x, .. }` on a pointer gives a copy of the
  field.
- **Literals** need exactly the type of the value. A whole number doesn't fit an `f64`, as everywhere else. `0.0` also
  fits `-0.0`, and no number fits NaN. Floats and text have no ranges.
- **A `match`** must cover every value (E0313). An arm with an `if` doesn't count. A pointer is never null, so it
  needs no arm of its own. A `match` on an enum without variants needs no arms at all.
- **A `let` or a `for`** needs a pattern that always fits. `if let` and `while let` don't, and get no warning if it
  does.
- **A pattern that is never reached** is W0001, and so is a range such as `9..=1` with no value in it.
- **The type of a `match`** is that of its arms, found like the one of an `if`.

### Loops over values

- **`for i in a..b`** and `a..=b` need two ends of one integer type. The body can decide which one it is, and if nothing
  does, it is `i32`.
- **`for x in s`** goes through a slice, or through the array that a pointer leads to, and `x` is a pointer to each
  value, with `const` if `s` has it. For an array itself, `x` is a copy of each value. `BodyTypes::for_values` has this
  type. The pattern then fits like in a `let`, so `&x` copies, and `(a, b)` takes a pair apart, on a pointer too.
- **Anything else** after `in` is E0323: a number, a text, or a pointer to a slice, which isn't a slice itself.

### Constants

- **A constant value** can have literals, operators, `as`, other constants, `if`, structs, enums, tuples, arrays,
  their fields and values, `len()`, and the addresses of global variables. Everything else is E0310: calling a
  function, a variable, reading a global variable or something through a pointer, and calculating with an address.
- **Calculations that always fail** are E0319, in every build: a result that doesn't fit, dividing by zero, shifting
  by too much, and an index or a part of an array that doesn't exist. Only a part that is left out because of a
  known condition can have them.
- **The length of an array** is a constant value with the type `usize`.
- **In a pattern**, a constant fits the values that are equal to it. It can have fields, but no arrays, addresses or
  NaN, and at most 10,000 parts (E0305). A pattern with a constant counts as covering its value.
- **`&X`** is a `*T` for a `static mut`, and a `*const T` for a `static` and for a constant.

### Layouts

Fields are stored in order of falling alignment, and those with the same alignment in the order of the source. That
way there is unused space only at the end. Programs can't rely on this order, and C can't know it, so only numbers,
`bool`, pointers and `()` go to and from C functions (E0318). If several modules declare the same C function, the
declarations must agree (E0322), because there is only one of it in the program; only what pointers point to can
differ. A type can have at most 2,147,483,647 bytes (E0312).

An enum starts with a number for its variant: one byte for up to 256 variants, two for up to 65,536, and else four.
The fields of each variant follow in order of rising alignment, so that small ones fill the space behind the number.
Two kinds of enums need no number:

- One with a single variant, which is stored like a struct.
- One with two variants, if one has no content and the other one contains a pointer, a slice or a text. These are
  never null, so null stands for the empty variant. `enum Maybe { None, Some(*T) }` is as large as a pointer. If the
  `*T` is all there is, the enum can also go to and from C, where the empty variant is `NULL`.

How a value is passed around depends on the fields that have content:

| Fields with content | `ValueKind` | Example |
|---|---|---|
| none | `Nothing` | `()`, `struct Marker;` |
| one | the same as that field | `struct Meters(f64);` |
| two simple ones | `Pair` | `struct Point { x: f64, y: f64 }` |
| anything else | `Memory` | three numbers, and every array with content |

An enum with a number is a `Scalar` if none of its variants has content, and `Memory` otherwise. One that uses null is
passed like its content. In a `Pair`, the other value then has none for the empty variant, so nobody may rely on it.

Slices and text are a `Pair` of a pointer and a length. An array is always in memory, because an index that is only
known when the program runs needs an address.

## Example

```crust
fn f(small: u8) -> bool {
    let limit = 10;
    small < limit
}
```

`limit` starts as "some integer". The comparison makes it equal to `small`, so it is a `u8`, and 10 is
checked against the range of `u8` at the end.
