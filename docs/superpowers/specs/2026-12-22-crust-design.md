# Crust: language and compiler design

Status: approved on 2026-12-23. Milestones 1 and 2 of [section 9](#9-building-it) are built: everything here except
generics, traits, `for`, ownership, macros, attributes, closures and the standard library. Section 4 was rewritten on
2026-12-25. Its rule, the errors and warnings, and `--ignore-restrict` are built.

Each choice is marked **[decided]** (made by the language's owner) or **[proposed]** (filled in
by Claude, open to change). Choices that came up later, in the plans for the milestones, are in
[section 11](#11-choices-from-the-plans). Syntax in examples is as intended for v1.

## 1. Intent

Crust is a general-purpose, low-level, compiled language: C's directness with Rust's modern
conveniences, and without the borrow checker, references or lifetimes.

- What C lacks: generics, proper objects, modules and libraries. **[decided]**
- What Rust gets wrong: the borrow checker, lifetime constraints, and how much rewriting a small
  change causes. Trait bounds are fine. **[decided]**

### Goals

1. **Fast programs come first.** LTO, aggressive optimization, inlining and vectorization are
   required. **[decided]**
2. **A clean, readable compiler, written in Rust,** where every stage is planned and documented.
   HIR and MIR each have a printer, debug views and tests. **[decided]**
3. **Clear errors and real recovery.** One run reports every independent mistake. **[decided]**
4. **Fast algorithms** in the compiler: each stage scales close to linearly. **[decided]**
5. **A full compiler:** source to a working `.exe`, debug and release, with debug information
   that works in Visual Studio. **[decided; debug information proposed]**

When goals conflict **[proposed]**: correct output, then program speed, then good errors, then
readable compiler code, then compile speed.

### Targets **[proposed]**

- Release builds within 10% of the same program in C under `clang -O3`, over a benchmark set.
- 100,000 lines checked in under one second, not counting LLVM.
- Invalid source never crashes the compiler.

### Not in v1

- Package manager, prebuilt binary libraries, reading C headers, networking, threads, async.
  **[decided]**
- Procedural macros and the full power of Rust's `macro_rules!`. Both are planned for later.
  **[decided]**
- Incremental compilation, a language server, backends other than LLVM, a self-hosted compiler.
  **[proposed]**

### What would make this a failure

- Lifetimes, or anything that spreads through signatures the same way, coming back.
- Undefined behaviour that is not written down in section 5.
- A stage nobody can inspect or explain.

## 2. The language at a glance

```
use std::fs;
use json;

trait Shape {
    fn area(*const self) -> f64;
}

struct Circle { radius: f64 }              // plain data: copies

impl Shape for Circle {
    fn area(*const self) -> f64 { 3.14159 * self.radius * self.radius }
}

struct Canvas<T: Shape> {
    name: String,                          // has a destructor, so Canvas moves
    shapes: List<T>,
    selected: Option<*T>,                  // points into `shapes`
}

impl<T: Shape> Canvas<T> {
    fn total(*const self) -> f64 {
        let mut sum = 0.0;
        for s in &self.shapes { sum += s.area(); }
        return sum;
    }
}

fn main() -> Result<(), Error> {
    let text = fs::read_file("config.json")?;
    let value = json::parse(&text)?;
    println!("{}", value);
    return Ok(());
}                                          // `value` and `text` are freed here
```

## 3. Language rules

### 3.1 Values, moves and destructors

- A type has a destructor if it implements `Drop` or contains a field that does. Such types
  **move**; all others are plain data and **copy**. Destructors run automatically.
  **[decided]** There is no `derive(Copy)`. **[proposed]**
- Using a moved variable is a compile error. **[decided]**
- Generic values are treated as moving. Copying one requires `T: Copy`, which plain data
  satisfies automatically. **[proposed]**
- Moving one field out of a local struct is allowed if the struct has no `Drop` of its own. The
  remaining fields are freed at the end of the scope. Assigning the field again makes the struct
  whole. **[proposed]**
- Moving a value out through a pointer or an index is a compile error, because it would be freed
  twice. The explicit operations are: **[proposed]**

  | Operation | Effect |
  |---|---|
  | `take(p)` | Moves the value out. The memory now counts as uninitialized. |
  | `replace(p, v)` | Moves the old value out and puts `v` in its place. |
  | `write(p, v)` | Stores `v` without freeing what was there. |
  | `drop_in_place(p)` | Frees the value and leaves the memory uninitialized. |
  | `*p = v` | Frees the old value, then stores `v`. |

- Order **[proposed]**: locals are freed in reverse order of declaration, fields in declaration
  order. A temporary is freed at the end of its statement, or before the body for an `if` or
  `while` condition. Taking the address of a temporary in a `let` is an error.
- Evaluation is strictly left to right, receiver first. In an assignment the right side is
  evaluated before the place. **[proposed]**

### 3.2 Pointers

- `*T` reads and writes; `*const T` only reads. No references exist. **[decided]**
- Receivers are `self` (consumes), `*self` (modifies) and `*const self` (reads). **[decided]**
- `&x` gives `*T` when `x` is `let mut`, otherwise `*const T`. `*T` converts to `*const T`
  implicitly; the reverse needs a cast. `const` is shallow, as in C. **[proposed]**
- `.` works through any number of pointers, and through `Box`. **[proposed]**
- `p[i]` and `p + n` work as in C and are unchecked. **[proposed]**
- Pointers are not tracked and may dangle. **[decided]**
- `*T` is never null. A pointer that may be null is `Option<*T>`, at the same size. **[proposed]**
- There is no `unsafe` keyword. **[proposed]**

### 3.3 Types

- Integers `i8`–`i128`, `u8`–`u128`, `isize`, `usize`; `f32`, `f64`; `bool`; `char`; tuples;
  arrays `[T; N]`. Conversions use `as`. **[proposed]**
- Slices are a pointer and a length: `*[T]` and `*const [T]`. **[proposed]**
- `String` owns UTF-8 text. `str` is a read-only pointer and length that copies freely. String
  literals are `str`; `c"text"` is a null-terminated `*const u8`. **[proposed]**
- The compiler orders struct fields for size and alignment. `#[repr(C)]` keeps declaration
  order. **[proposed]**
- `const` is a compile-time value. `static` and `static mut` are global variables with
  compile-time initial values; their destructors never run. **[proposed]**

### 3.4 Structs, enums, traits and generics

- Structs with methods, plus traits as interfaces. No class inheritance. **[proposed]**
- Generic bounds are required and checked once, at the definition. **[decided]**
- Traits have associated types and constants, default methods, supertraits and `where` clauses.
  Integer constants can be generic parameters, for array lengths, but v1 has no arithmetic on
  them in types (`[T; N + 1]`). **[proposed]**
- Any module may implement any trait for any type. Two implementations that overlap anywhere in
  the program are an error. This replaces Rust's orphan rule. **[proposed]**
- Dynamic dispatch uses `*dyn Trait` and `Box<dyn Trait>`. Methods that take `self` by value or
  have generic parameters cannot be called through `dyn`. **[proposed]**
- Types are inferred inside functions. Signatures are always written out. **[proposed]**
- A parameter has one name, for its function and for callers. **[decided]** v1 has no named arguments, but
  they can be added later: `f(size: n)` and two functions with the same name are errors until then. Functions
  would then be chosen by the names of their arguments, never by types or `restrict`. Calls would only need
  the names where several functions share one, and a trait's method would have the names that the trait
  gives it. **[proposed]**

### 3.5 Loops and patterns

Loops and patterns follow Rust's rules, with pointers in place of references. **[decided]**

```
for s in &self.shapes { s.size += 1; }     // a pointer to each element; the list stays
for &n in &numbers { total += n; }         // a copy of each element; plain data only
for s in names { archive.push(s); }        // moves the list; each element is yours
for s in events.drain() { handle(s); }     // moves the elements out; the list stays, empty

match self {                               // `self` is a pointer, so names bind pointers
    Null         => print!("null"),
    Number(n)    => print!("{}", n),
    Array(items) => for item in items { item.print(); },
}
```

- What follows `in` is an ordinary expression: `list` moves the list, whatever its elements are,
  and `&list` takes its address. Using a moved list is an error that suggests `&list`.
- `&list` gives `*T` elements when the list can be modified, otherwise `*const T`.
- Matching on a value moves or copies its contents. Matching on a pointer binds pointers to the
  contents, so inspecting an object never moves out of it.
- `&name` in a pattern matches a pointer and copies what it points to.

Details **[proposed]**. The first, `loop`, labels and what follows `in` are built, see section 11:

- `for` works on ranges of integers, slices, arrays and pointers to arrays without a trait, which is also fast in debug
  builds. An array gives copies, and is only copied as a whole if the loop could change it.
- `for` also works on any type that implements `IntoIterator`. `List<T>`, `*List<T>` and
  `*const List<T>` each have their own implementation, as in Rust.
- `loop` has the value of its `break`. Loops can have labels, such as `'rows:`.
- What follows `in` is calculated once. Temporary values in it stay until the loop ends.
- Leaving a loop early frees the elements that a moved list or a `drain` had not reached.
- `drain` takes over the list's memory and leaves the list empty, so pushing to the list inside
  the loop is safe. Afterwards it gives the memory back, unless the list has allocated its own.
  The list must not be moved or freed during the loop.
- Growing a list inside `for s in &list` can leave the loop with a dangling pointer, which is
  undefined behaviour (section 5).

### 3.6 Closures **[proposed]**

- One trait, `Fn(A) -> R`, instead of Rust's three. A closure that would move a captured value
  out of itself is rejected. Calling one takes `*self`, so it may change its captures.
- `|x| ...` captures by pointer; `move |x| ...` captures by copy or move. Returning or storing a
  non-`move` closure gives a warning, because its captures would dangle.

### 3.7 Errors, panics and arithmetic

- `Option`, `Result` and `?`, which converts errors through `From`. **[proposed]**
- A panic prints a message with its source location and ends the program. It does not unwind, so
  destructors do not run. **[proposed]**
- There are three builds. A **debug** build isn't optimized and checks the program while it runs. A
  **release** build is optimized and checks nothing. A **dev** build is a release build with the checks
  of a debug build. **[decided]**
- A check that fails panics. The checks look for:
  - integer overflow, and shifting by the type's width or more. A release build wraps, and uses the low
    bits of the shift. **[proposed]**
  - an index or a range that isn't inside its array, slice, list or text. `get_unchecked` is never
    checked. **[decided]**
  - dividing by zero, dividing the smallest integer by -1, a range that cuts a character of a text in
    half, and the condition of a `match` arm that changes the matched value to one that no later arm
    covers. **[proposed]**
- Apart from overflow and shifts, what a check would find is undefined in a release build (section 5).
  **[decided]** for indexes and ranges, **[proposed]** for the others.
- What a program says itself, such as `panic!`, `assert!` and `unwrap()`, is in every build.
  **[proposed]**
- Converting a float to an integer clamps to the integer's range; NaN becomes 0. **[proposed]**
- Loops that never end are allowed. Running out of stack ends the program. **[proposed]**
- A calculation or an index that the compiler knows to fail is an error in every build. **[proposed]**

### 3.8 Modules and libraries

- One module per file, folders nest modules, items are private unless `pub`. **[proposed]**
- `use` brings names in **[decided]**: `use a::b;`, `use a::{b, c};`, `use a::b as d;`. `pub use`
  also makes the name available to other modules. There are no `mod` declarations, because files
  and folders already define the modules. **[proposed]**
- A library or program is a folder with a `crust.toml` that names it, lists the folders of the
  libraries it uses and any C libraries to link. Libraries cannot depend on each other in a
  circle; modules inside one can. **[proposed]**

### 3.9 Macros

- Rust's `macro_rules!` core: patterns, `$x:expr` fragments, repetition, `name!(...)`. Macros are
  ordinary items, made visible with `pub` and brought in with `use`. **[decided in outline]**
- Names inside a macro resolve where the macro was defined. **[proposed]**
- In v1 **[the split is proposed]**: the fragments `expr`, `ident`, `ty`, `literal`, `block` and
  `tt`; repetition; macros used as expressions, statements or items; and macros that call macros,
  themselves included, up to a depth limit.
- Later **[decided; the list is proposed]**: the remaining fragments, nested repetition, macros
  that generate imports or other macros, and procedural macros, including custom derives.
- `print!`, `println!`, `format!`, `panic!` and `assert!` are built in, because their format
  strings are checked at compile time. **[proposed]**

### 3.10 Attributes

Attributes are part of v1 **[decided]**; the set is **[proposed]**. Unknown ones are an error.

| Purpose | Attributes |
|---|---|
| Generated code | `derive(Debug, Eq, Ord, Hash, Clone)` |
| Layout | `repr(C)`, `repr(packed)`, `repr(align(N))` |
| Speed | `inline`, `inline(always)`, `inline(never)`, `cold`, `target_feature(...)`, `fast_math` |
| Building | `cfg(...)`, `test`, `link(...)`, `export(...)` |
| Diagnostics | `must_use`, `deprecated`, `allow(...)`, `deny(...)` |

`fast_math` lets floating-point operations be reordered and combined. It does not assume that
NaN or infinity never occur.

## 4. Aliasing

### 4.1 The rule **[decided]**

Pointers may overlap in any way, and memory may be read through any of them. A function can ask for
more with `restrict`:

> If a function accesses memory through a `restrict` parameter, and that memory is modified while the
> function runs, then every access to it in that time must be through that parameter. Breaking this
> promise is undefined behaviour.

So a forgotten `restrict` costs speed, but never gives a wrong result.

Details **[proposed]**:

- It stands before the name: `restrict out: *T`, `restrict text: str`, `restrict *self`. **[decided]** Its
  type must be a pointer, a slice, `str`, a `dyn` pointer or an `Option` of one of them. Declarations of C
  functions can have it too, for the errors and warnings in 4.4.
- "Through that parameter" means the object itself, and elements reached from the parameter by arithmetic
  or indexing. It does not extend through pointers stored inside the object: `restrict *self` covers a
  list's pointer and length, not its elements.
- Only memory that is really accessed counts. Two halves of an array can be two `restrict` slices.
- What counts is the pointer that the arithmetic starts from: `q + (p - q)` is reached from `q`, even
  though it has the address of `p`. A pointer made from a number is reached from every pointer that the
  number was made from, so pointers with a tag in their low bits work.
- "While the function runs" includes everything it calls. Freeing memory counts as modifying it. Memory
  that nobody modifies can always be shared.
- `*const` is no exemption: it means "I won't write through this", not "nobody will write to this".
- It belongs to the parameter and is no part of its type. So it can't be written on variables, fields,
  results or type arguments, and `T` never stands for a type with it. `restrict p: *T` works for every `T`.
  `restrict x: T` is an error where the function is defined, since `T` may not be a pointer.
- A trait's methods can't have it. Each implementation chooses for itself. **[decided]** So whoever calls a
  method through a trait can't see the promise there. Where the implementation is known, which is always so
  except with `dyn`, the compiler checks the call against it as in 4.4.
- A function with a `restrict` parameter can't be passed as an `Fn` itself, only called from a closure, since
  the promise isn't visible in an `Fn` either. Whether that should follow the rule for traits is **[open]**.
- There are no rules based on types. Reading memory as a different type is allowed, as long as the memory
  is initialized and the value is valid for that type (section 5). This may change, see 4.5.

### 4.2 When to write it

A loop gets slow when it writes to memory and then has to read the same things again in every round,
because the write could have changed them: the pointer and the length of a list, the size of a matrix, an
input. `restrict` belongs on the parameter through which those are read.

**Useful:**

```
// Each byte could change `self.used` and `self.bytes`. With `restrict`, the loop copies many
// bytes at once: 12 ns instead of 846 for 1,000. LLVM checks before it whether the bytes overlap `text`.
fn put_all(restrict *self, text: *const [u8]) {
    let mut i = 0;
    while i < text.len() { self.bytes[self.used] = text[i]; self.used += 1; i += 1; }
}

// Each element could change `self.used` and `self.items`. 6 times faster.
fn scale(restrict *self, by: f64) {
    let mut i = 0;
    while i < self.used { self.items[i] *= by; i += 1; }
}

// Each element of `out` could change `a` and `b`. 4 times faster.
fn multiply(restrict out: *Mat4, a: *const Mat4, b: *const Mat4) { ... }
```

If several structs are read again, each of them needs it. For matrices that store their size and a
pointer to their elements, it takes a `restrict` on `out`, `a` and `b`. One or two gain little.

**Useless.** The compiler makes the same code with and without it:

```
// Only reads, and calls nothing. If it called an unknown function in every round, `restrict` would help,
// since that function could change the list.
fn total(restrict *const self) -> f64 { ... }

// The only memory in this function. The pointer and the length of a slice are values of their own, which
// no write to the elements can change.
fn scale(restrict values: *[f64], by: f64) { ... }

// `self` is read once, before the loop.
fn scale(restrict *self, by: f64) {
    let items = &self.items[0..self.used];
    let mut i = 0;
    while i < items.len() { items[i] *= by; i += 1; }
}

// Nothing is read after the write.
fn move_to(restrict point: *Point, other: *const Point) { point.x = other.x; }

// `out` has one already, and `a` and `b` are only read, so it doesn't matter whether they overlap.
fn multiply(restrict out: *Mat4, restrict a: *const Mat4, restrict b: *const Mat4) { ... }
```

**Hardly useful:** a simple loop from one long slice into another. LLVM compares the addresses once before
the loop and then works on several values at once anyway. `restrict` saves that comparison, up to 1.2 times
faster. It can matter more for short slices, or if a loop is too complicated for the comparison.

**Wrong:**

```
fn scale(restrict color: *Color, by: *const i32) {
    color.red *= *by; color.green *= *by; color.blue *= *by;
}
scale(&color, &color.red);       // `by` leads into `color`, which changes
```

Without `restrict`, this is allowed and uses the new value of `red` for the other two. If one fixed value
is meant, take it by value: `by: i32`.

Often there is something better than `restrict`. `for x in &list` reads the pointer and the length once,
and so does a loop over a slice in a local variable, as in the third useless example.

### 4.3 What it gives

Measured with a trial version of the compiler on 2026-12-25, in nanoseconds, in release builds. The
functions were kept from being inlined:

| Loop | No mark | `restrict` | Local variables instead |
|---|---|---|---|
| Scale a list of `f64` | 347 | 53 | 53 |
| Add to a list of `u64` | 346 | 53 | 53 |
| Move particles, one list for each coordinate | 1,290 | 247 | 254 |
| Multiply matrices that store their size | 251,000 | 21,000 to 27,000 | 21,000 to 27,000 |
| Escape a text into a buffer | 3,720 | 1,430 | 1,410 |
| Minimum, maximum and sum into a struct | 493 | 326 | 150 |
| Multiply 4 x 4 matrices | 13.5 | 3.3 | 4.5 |

In one of 31 loops, `restrict` made things worse: the 4 x 4 matrices with local variables took 5.4 with it.
Differences up to 1.4 times can also be chance. Sorting became exactly the same code with and without
`restrict`, and took between 4,460 and 6,110, depending on where the code is in memory. The finished compiler
gave the same picture later that day: 6.6 times for the list of `f64`, 3.8 for the particles, 11.7 for the matrices
that store their size, 2.6 for the text and 4.6 for the 4 x 4 matrices.

If a function is inlined, LLVM often sees that nothing overlaps, and needs no mark. If it can't see that,
the `restrict` of the inlined function still helps, because the function is optimized before (6.6). When all
of these loops were inlined into one small program, 49 of its 51 inner loops were the same code with and
without `restrict`. Only the 4 x 4 matrices became faster, by 1.3 to 2.3 times.

Five small whole programs without a mark took between 0.84 and 1.01 times as long as with every pointer
parameter restrict, which was the rule before.

### 4.4 Safeguards **[proposed]**

1. Error: two arguments that lead to the same variable, as in `scale(&color, &color.red)`, if one of the
   two parameters is `restrict` and one of the two isn't `*const`. Two different fields are fine, and so is
   `multiply(&out, &m, &m)`. This is an error even if the function changes nothing in this case, since the
   compiler doesn't look into it.
2. Warning: an argument that is a pointer stored in what another argument leads to, as in
   `canvas.grow_all(canvas.selected)`, if one of the two isn't `*const`, and
   - its own parameter is `restrict`, or
   - the other one is, and has a value of that type inside, or could be inside one itself. With
     `restrict *self`, `selected` may lead to a radius that is stored in the canvas itself. The elements of
     a list are elsewhere, so there is no warning.
3. `--ignore-restrict` builds the program as if there were none. If a mistake disappears with it, one of
   the promises is wrong.
4. After v1: a checked build that stops when a promise is broken, and a report of the loops that read the
   same values again in every round, since nothing else shows a forgotten `restrict`.

### 4.5 Strict aliasing, perhaps later **[open]**

Loops first get fast [without a mark and without a rule about types](2026-12-26-fast-loops-design.md): through `for`,
ownership, and a repair for LLVM. **[decided]** Only if a larger program still needs more afterwards, a pass of our own
gets the rule as well, so that LLVM needn't know anything about types. What the rule would say exactly is in [a design
of its own](2026-12-25-strict-aliasing-design.md). The rest of this section is what led to it.

The rule would be: memory has the type that it was last written as, and may only be read as that type.
Bytes are the exception, in both directions. So a write of one type can't change what is read as another
one. The more exactly types are told apart, the more this gives:

| Told apart | Example | Price |
|---|---|---|
| Numbers of different types, and pointers | Writing an `f64` can't change a length. The lists and particles above would be fast without a mark. | `usize` and `u64` have to be different types, which breaks code that shares memory with C. |
| Pointers to different types | Writing a `*Node` can't change a `*u8`. | Code that stores any pointer as a `*u8` has to read it as one again. |
| Fields of different structs, if both are reached through their struct | Writing `particle.id` can't change `list.used`, even if both are `usize`. | A struct can't be read as another one with the same fields. |

Fields help little if the elements of a list are plain numbers: writing a `usize` through a `*usize` could still
change the length. The trial below only has the first row. **[proposed]**

The rule is left out because LLVM 23 has no reliable way to express it:

- The rule lets the compiler move a read *up*, ahead of an earlier write of another type. It must not
  move a read *down* past a later one, because that is how memory gets reused. What LLVM can be told, with
  TBAA or with scopes for `noalias`, has no direction.
- So the vectorizers move writes ahead of earlier reads, and so does the step that moves code out of
  loops (LICM). In this loop, the write lands in front of it, and the first read gets the wrong value if
  `w` leads to `u[0]`: `while i < 16 { let a = u[i]; *w = 77; s ^= a; i += 1; }`, with a `u: *u64` and a
  `w: *u32`. Clang 23 does the same in C under `-fstrict-aliasing`, although this is valid there for memory
  from `malloc`. GCC 13 gets it right.
- Random tests only find this if they write neighbouring values as several types and use what they read
  later. 112,000 functions that used one address found nothing. With better tests, 1 in 90 was wrong.
- Keeping the notes for LLVM only until vectorization still leaves LICM: 4 of 52,800 functions were wrong.
- A pass of our own on the MIR could use the rule, so that LLVM needn't know it. It is set aside for now. A
  trial made 3 of 24 loops 5 to 7 times faster. Three others got slower, two of them for unknown reasons. More
  loops would gain if small functions such as `push` were inlined on the MIR first. Five small whole programs
  gained nothing. A review found four mistakes in the trial, two of which silently gave wrong results. They
  are repaired, but nobody except the author has tested that. The other two rows of the table haven't been
  tried.
- A pass could also do without a rule: it makes two versions of a loop, and checks once before it whether the
  object and the elements of its slice overlap. Rejected, since it is fragile: it only works if the range is
  known. **[decided]** Nothing new would be undefined, and it would work for bytes and equal types too.
  Written by hand, scaling 1,000 elements of a list took 50 ns instead of 331, and copying 1,000 bytes into a
  buffer 8 instead of 846. The code gets larger, and it can't work for plain pointers, whose length is
  unknown. The times were only measured by the author.
- The last way is a marker where memory changes its type, such as `mem::reuse`. Then LLVM's TBAA is
  right, but a forgotten marker gives wrong results in arenas and free lists.

To keep this possible, programs shouldn't get used to reading memory through a pointer of another type.
It is allowed, but the documentation says that this may change, and there is a better way from the start:
floats have `x.to_bits()` and `f64::from_bits(n)`, and everything else can be copied as bytes. **[proposed]**

## 5. Undefined behaviour

This is the complete list for v1. Anything not listed has defined behaviour. **[proposed]**

1. Breaking the promise of a `restrict` parameter (section 4).
2. Accessing memory through a pointer that is dangling, out of bounds or misaligned, or freeing it
   twice. Pointer arithmetic that leaves the array it started in, other than to one past its end.
3. In a release build, whatever a check of the other builds would find, except overflow and shifts: an
   index or a range that isn't inside its array, slice, list or text, a range that ends before it starts
   or cuts a character in half, dividing by zero or the smallest integer by -1, and changing a matched
   value to one that no later arm covers.
4. A `*T` or `*const T` that is null.
5. Reading uninitialized memory, including the padding between struct fields.
6. A value its type does not allow: a `bool` other than 0 or 1, an unknown enum tag, an invalid
   `char`, or a `str` that is not UTF-8.
7. Writing to a string literal or a constant.
8. Two threads accessing the same memory without synchronization, when one of them writes.
9. Breaking the stated conditions of a function named `*_unchecked`.
10. Calling a C function with the wrong signature.
11. Using a pointer made from a number for a variable, unless the number was made from the address of that
    variable. An address plus or minus something belongs to the variable that it started in. **[decided]**

Every entry gets a page with an example, the symptom, and how to avoid it.

Number 11 is what rule 2 says about pointer arithmetic, for numbers. Marks in low bits, rounding up, `^`, and numbers
that were stored stay allowed. The rule covers all wrong results in 2,160 small programs: 34 of 720 that reach a
variable by a number, and 72 of 1,440 that compare the end of one variable with the next one. Only the author has
tested this.

The alternative was to make it right: the compiler hides from LLVM where a pointer from a number comes from, with an
empty `asm` at the cast. Then none of these programs was wrong, but some loops got slower. One that calculates an
address as a number every round is no longer vectorized: 884 ns instead of 96 for the sum of 4,000 `i32`. An arena that
rounds up with a cast took 597 ns instead of 398 for 1,000 objects. Hiding only after LLVM's optimizer costs
nothing, but left 66 of the 72 wrong. A library function could still offer this for the rare program that needs it.

## 6. Compiler

### 6.1 Stages

```
source files
  -> lex and parse          AST, with error nodes
  -> cfg, imports, macros   resolve imports and macro names, then expand
  -> resolve names          every name points at a definition
  -> build HIR              simplified tree, not yet typed
  -> type check             types, traits, method lookup
  -> build MIR              control-flow graph, still generic
  -> move check             use after move, uninitialized variables
  -> destructors            place drops, remove flags that are statically known
  -> specialize generics    one copy per set of types actually used
  -> optimize MIR           fewer copies, build return values in place
  -> LLVM IR -> optimize -> object file -> link
```

HIR and MIR as separate, documented stages are **[decided]**. The order is **[proposed]**.

- Expansion keeps a queue of macro calls still to expand and works until it is empty. In v1, macro
  names are all known before it starts. Macros that generate imports or macros will only need to
  add names while the queue runs, not a new stage.
- Macros receive and return tokens, with their source positions and expansion history. Procedural
  macros can later use that same boundary. How their code runs at compile time is left open.
- Moves and destructors are handled on MIR because `?`, `break` and conditional moves need a
  control-flow graph.
- Errors in generic code are found once, before specialization.
- Drops of a generic `T` stay in MIR as "drop T" and disappear in specialization when `T` has no
  destructor.

### 6.2 Crates **[proposed]**

| Crate | Job |
|---|---|
| `crust_source` | Files, spans, line lookup, interned names |
| `crust_diagnostics` | Building, collecting and printing errors |
| `crust_syntax` | Tokens, lexer, AST, parser |
| `crust_expand` | `cfg`, macro lookup and expansion, macro name scopes |
| `crust_resolve` | Modules, imports, names |
| `crust_hir` | HIR, its builder and verifier |
| `crust_typeck` | Types, inference, traits |
| `crust_mir` | MIR, its builder, verifier, analyses and optimizations |
| `crust_mono` | Specializing generics |
| `crust_codegen` | The only crate that uses LLVM |
| `crust_driver` | The `crust` command, linking |

The standard library lives in `library/` and is written in Crust.

### 6.3 What every representation provides

AST, HIR and MIR each have **[decided for HIR and MIR, proposed for the AST]**:

- a page in `docs/compiler/`: its purpose, data structures, invariants, algorithms with their
  cost, and a worked example;
- a stable text printer, available as `crust build --dump=hir` and similar, for one function or
  the whole program;
- a verifier for its invariants, run after each pass in test and debug builds of the compiler;
- snapshot tests against the printed form.

MIR can also be written as a graph (`--dump=mir-graph`).

### 6.4 Parser and errors

- Hand-written recursive descent, with precedence climbing for expressions. **[proposed]**
- Recovery **[proposed]**: insert an obviously missing token, or skip to a safe point such as
  `;`, `}` or the start of an item. Failed parts become error nodes that later stages skip.
- A value whose type is unknown because of an earlier error causes no further errors.
  **[proposed]**
- Every error has a code, the source line, the cause, and a suggested fix when there is an
  obvious one: **[proposed]**

```
error[E0302]: `text` was moved and can't be used again
  --> src/main.crust:9:14
   |
 7 |     let copy = text;
   |                ---- moved here
 9 |     println!("{}", text);
   |                    ^^^^ used after the move
   |
   = help: use `text.clone()` if you need both
```

- Errors in macro output show both the call and the line inside the macro. **[proposed]**

### 6.5 Algorithms **[proposed]**

- Names are interned; types, items and nodes are stored in arrays and referred to by 32-bit ids.
- Type inference uses union-find. Trait implementations are indexed by trait and outermost type.
- Dataflow analyses use bitsets, with a worklist in reverse postorder.
- Files are parsed, and function bodies checked, in parallel. Results are ordered by id, so the
  same source always gives the same output.

### 6.6 Making programs fast

- Release builds put the whole program, libraries included, into one LLVM module and run the
  `-O3` pipeline over it. This gives LTO by construction. Splitting it up for faster builds comes
  later. **[proposed]**
- `restrict` parameters become LLVM `noalias`, which promises the same. If the pointer may get into memory
  or a number, LLVM isn't told: it can mix up equal numbers that come from different pointers, which gave
  wrong results in a test. The same goes for a pointer that is compared with one that may come from
  elsewhere: after `if p == &GLOBAL`, LLVM uses one in place of the other, and Clang gets such a program
  wrong too. Two pointers in one struct count as different ones. Without any `restrict`, the same happens
  to a pointer that is equal to the end of another global variable, constant or text, so each of them has
  an unused byte behind it. This follows the pointer into the functions that are called. C functions, and
  those called through `dyn` or `Fn`, may do anything with it. Slices, `str` and `dyn` pointers are passed as
  two separate values, and only the pointer to the data is `noalias`. Declarations of C functions get
  nothing. **[proposed]**
- Small functions are inlined before LLVM optimizes their loops, and then copies of the same value are merged. Otherwise
  a function keeps `*best` in a register, and its caller has a second one for the variable that `best` leads to. LLVM
  doesn't see that both are always equal, and a loop with `if x > *best { *best = x; }` isn't vectorized. **[decided]**
- A call of a function with `restrict` is only inlined after a first round of optimization, which includes the
  vectorization of code without loops. This holds for `inline(always)` too. Then these functions are inlined, and
  copies are merged again.
  It is inlined at once if each of its `restrict` parameters gets another `restrict` parameter of the caller, or
  something reached from it, and no other argument is reached from the same one, since the promise of the caller then
  says the same. If the caller's `restrict` is on something else, inlining at once loses the promise: a small
  calculation with four numbers wasn't vectorized and took 1.8 instead of 1.6 ns. LLVM's own way is to keep the promise
  as notes on the inlined code, but LLVM 23 takes those for a promise about all rounds of a loop around it, which
  gives wrong results, in C too. So the notes are off. Inlined 4 x 4 matrices took 2.9 ns this way and 9.2
  without the first round, which made building a large program 6 % slower. Only a loop that calls a small
  `restrict` function in every round was faster with LLVM's notes, 278 instead of 420. **[proposed]**
- `for` loops and slice operations read the pointer and length once. **[proposed]**
- `List` has `extend`, which makes room and writes the length only once. Appending 1,000 `u64` that way took
  51 ns, and 440 ns with a `push` for each. Calling `reserve` before the loop isn't enough: each value could
  still change the list's length, unless the function has a `restrict` for the list. **[proposed]**
- Panic paths are marked cold and kept out of line. **[proposed]**
- Loop counters that provably cannot overflow are marked so for LLVM. **[proposed]**
- LLVM is told that memory is read-only only when the compiler has proved it, never because of
  `*const`. **[proposed]**
- Explicit vector types such as `f32x8`, and `target_feature` for individual functions.
  **[proposed]**
- Release builds target `x86-64-v3` (AVX2) by default; `--cpu` selects another. **[proposed]**
- One global allocator, plus an `Arena` in the standard library. **[proposed]**

What `restrict` gains is in 4.3. Those are small loops in cache, so they show what blocks the optimizer
rather than what whole programs will gain.

Bounds checks were measured with Crust itself on 2026-12-25. They cost nothing in a loop that runs to
the length they check against, because LLVM removes them there. A loop that runs to another number,
such as the used part of a buffer, was 4 to 10 times slower with them, because it could no longer work
on several values at once. That is why release builds have none. Five whole programs were equally fast
with and without them, and a loop that sorts was 20 % faster with them, because LLVM happens to arrange
it better. Telling LLVM that every index is in range, without checking it, gained nothing.

### 6.7 LLVM and linking

- LLVM 23.1 through the `llvm-sys` crate, version 231. LLVM through Rust bindings is
  **[decided]**; the crate is **[proposed]**. A small safe wrapper inside `crust_codegen` holds all
  the `unsafe` code.
- It links to `LLVM-C.lib` and `LLVM-C.dll` from the installed LLVM. Tested on 2026-12-23: a Rust
  program built, optimized and linked an `.exe` this way, with the Visual Studio linker.
- Inkwell was the first choice. Version 0.11.0 needs `llvm-config` and the C headers, which the
  installed LLVM lacks, so it would have required a separate 275 MB LLVM package.
- Windows x64 first. Linux must stay possible. **[proposed]**
- Passing structs to C by value follows the Windows x64 rules, which LLVM does not apply by
  itself. Crust's own calls use a faster internal convention. **[proposed]**

### 6.8 The `crust` command **[proposed]**

`crust build`, `run`, `check`, `test`, and `crust explain E0302`. Without an option, the build is a
debug build. `--dev` and `--release` select the others.

## 7. Testing **[proposed, except where section 6.3 says decided]**

- **Error tests:** a source file and the exact errors expected. Every error code has one.
- **Snapshot tests** for the AST, HIR and MIR printers.
- **Run tests:** programs with expected output, in every build.
- **Aliasing tests:** random functions whose pointers overlap in any way, with a `restrict` where the
  promise holds. The examples of section 4.2: the useful ones become faster code, the useless ones the
  same code.
- **Speed tests:** key loops must still vectorize; the benchmark set is compared with C.
- **Fuzzing:** random input never crashes the lexer or parser.

## 8. Approaches considered

| Question | Options | Choice |
|---|---|---|
| Cleanup | `defer`: nothing hidden, but manual frees. Automatic destructors: less to forget, but moves must be tracked. | Destructors **[decided]** |
| Generics | Bounds checked at the definition: errors found early. Checked per use: less to write, but errors come late. | Required bounds **[decided]** |
| Aliasing | Only `restrict`: a forgotten one costs speed but is never wrong, and list loops by index are about 6 times slower without it. Restrict by default, turned off with `alias`: fast without a mark, but a forgotten `alias` silently gives wrong results in ordinary code, such as callbacks. That was the first choice, until milestone 2. Types for reads: as fast for lists, and ordinary code works without a mark, but LLVM has no reliable way to express it. Types as in C: LLVM supports it, but reusing memory needs a marker. | Only `restrict` **[decided]**, types perhaps later (4.5) |
| Place of `restrict` | In the type, `*restrict T` or `restrict *T`: close to the pointer, but looks like a part of the type, so people would expect it in `List<...>` and in results. A real part of the type, as in C: generics could carry it to where the promise has no meaning. Before the name: further from the pointer, but can only be read as something about the parameter. | Before the name **[decided]** |
| Checks while a program runs | In every build: a mistake always ends the program, but some loops are 4 to 10 times slower. In every build, with a switch: fast for those who ask for it. Not in release builds: those are always fast, but a mistake is undefined there, so a `dev` build has both speed and checks. | Not in release builds, and a `dev` build **[decided]** |
| Compiler structure | Syntax tree straight to LLVM: least code, but destructors and moves become fragile. Stages with HIR and MIR: more code, each part inspectable. On-demand stages for incremental builds: best for editors, costly up front. | Stages with HIR and MIR **[decided]** |

## 9. Building it

This is too large for one plan. Each milestone gets its own plan and ends with a compiler that
works end to end. **[proposed]**

1. **First executable:** link LLVM from Rust; functions, integers, floats, `if`, `while` and
   scalar `extern` calls, through every stage, with printers, error reporting and a release build.
   Every name and source position carries its macro expansion from the start, even though
   expansion does nothing yet.
2. **Data:** structs, enums, `match`, pointers, arrays, slices, `str`, modules, `panic!`, the
   aliasing rule, and debug information for Visual Studio. After it, and before generics, comes the
   merging of equal copies (4.5). **[decided]**
3. **Abstraction,** in three parts. **[order decided]**
   - 3a: `loop`, labels, `break` with a value, and `for` over ranges, slices and arrays, which the compiler builds
     without iterators.
   - 3b: generics, `Option` and `Result`.
   - 3c: traits, operators, iterators, `for` over everything else, `zip`, and `?`, which only needs traits.
4. **Ownership:** moves, destructors, `take` and `replace`, `Box`, `List`, `String`, and the pass that uses
   ownership to make loops fast (4.5).
5. **Macros and attributes:** expansion, derives, formatted printing.
6. **Closures and `dyn`.**
7. **Standard library and the JSON tool,** the first real program. **[decided]**
8. **C structs by value and the 2D game** on an existing C library, plus the benchmark set.
   **[game decided]**

## 10. Left to the builder

Internal data layouts, exact error wording, the names of helper functions, the hash function and
list growth policy in the standard library, and the choice of test and benchmark crates.

## 11. Choices from the plans

The design left these open. They were made in the plans for milestone 2, which the owner approved
as a whole, and are built. Smaller ones are on the pages with decisions beside the plans.

**Data and pointers**

- A variant is written `Value::Null`, or `Null` after `use Value::Null;`. A plain name in a pattern
  that equals a variant of the matched type is an error, since it would fit everything.
- Arrays and slices take a `usize` as index, pointers also an `isize`.
- `p[i]` on a pointer to an array is the element `i` of that array, with a check, and will be the
  same for lists. In C it would step over whole arrays, which `*(p + i)` does here.
- `&s[1..3]` on a `str` is a `str`, and cutting a character in half is a mistake (3.7). `==` compares the text.
- Built-in types only have the methods `len()`, `as_ptr()`, `get_unchecked(i)` and `as_bytes()`.
- A `static` without `mut` is in read-only memory.
- A struct literal in a condition needs parentheses.
- A calculation with only constants that overflows is an error.

**Loops**

- Until there are generics, a range isn't a value: it can only stand behind `in`, in an index as in `&a[1..3]`, and in a
  pattern. `a..=b` can end with the largest number of its type.
- What follows `in` is read once. Changing the ends, the slice or the array inside the loop changes nothing for it.
- An array by value is copied before the loop if the loop has an assignment or a call. LLVM removes most of these
  copies, but not that of a large array behind a pointer. `for &x in &array` never copies it.
- `break` has a value only in a `loop`. `break` and `continue` in the condition of a `while` need a label.
- Code that nothing reaches is checked like all other code, as in Rust.
- `==` compares enums whose variants have no fields, and `as` gives the number of the variant.

**Modules and libraries**

- A `use` path always starts at the top: with a module or item of the project's root, or with a
  library. There is no `crate`, `super` or `self`.
- In code, the first name of a path is an item of the same module or something from a `use`.
- Types, functions and constants of a module share one set of names, and none may be called like a
  module directly below.
- What is private can be used in its module and the modules below it: items, fields and methods.
  Variants are as visible as their enum, and modules always are.
- Only the library that defines a type can have an `impl` for it, until there are traits.
- There is no `use` inside functions, and no `use a::*`.

**Debugging**

- `crust build` writes a `.pdb` beside the program, with `--release` too. `crust run` leaves debug information out, and
  its program is in `build/run`.
