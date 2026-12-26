# Code generation (`crust_codegen`)

## Purpose

Turns MIR into LLVM IR, lets LLVM optimize it, and writes an object file for the linker. No other crate
uses LLVM.

## Files

| File | What it does |
|---|---|
| `lib.rs` | The interface of the crate, and the declarations of all functions. |
| `function.rs` | The body of one function. |
| `calls.rs` | How functions get their arguments and return their results. |
| `restrict.rs` | What LLVM is told about `restrict`, and which calls it inlines late. |
| `merge.rs` | Finds copies: values in LLVM's code that are always equal. It knows nothing about LLVM. |
| `memory.rs` | Reading and writing places, and addresses. |
| `constants.rs` | The content of constants and global variables. |
| `runtime.rs` | The functions `crust_rt.…`. What depends on the operating system is only here. |
| `debug_info.rs` | What debuggers are told about functions, lines, variables and types. |
| `type_names.rs` | The names of types and fields for debuggers. |
| `visualizers.rs` | How Visual Studio shows enums, slices and text. |
| `llvm.rs` | A small layer over LLVM's C interface. It is the only file with `unsafe` code. |
| `build.rs` | Finds LLVM: in `CRUST_LLVM_DIR`, or else through the `PATH` folder that holds `LLVM-C.dll`. |

## From MIR to LLVM

| MIR | LLVM |
|---|---|
| Slot | An `alloca` at the start of the function. LLVM turns them into registers. A struct or tuple is just a number of bytes there, such as `[24 x i8]`. |
| `_1.2`, `_1[2]` | The address of `_1` and the distance from the layout. |
| `_1[_2]` | `getelementptr`, which counts in bytes times the size of a value. |
| `(_1 as Pair).0` | The address of `_1` and the distance of this field in the layout. |
| `variant(_1)` | The number at the start of the enum, or whether its pointer is null. |
| `switch` | `switch` |
| `str`, slices | Two values: a `ptr` and an `i64`. |
| `"text"`, `c"text"` | The address of a constant, and the length. Only the second ends with a zero byte. |
| `&COUNT`, for a global | `@crust.COUNT` |
| `[x; n]` | `llvm.memset` if all bytes are the same, as in `[0; 1000]`. Otherwise a loop. |
| `text_equal(a, b)` | `crust_rt.text_equal`, which compares the lengths and then calls C's `memcmp`. |
| Block | A block with the same name. A block `start` before them reserves the slots. |
| `bool` | `i1` while it is computed, one byte in memory. |
| `()`, empty structs | Nothing. They are not passed to functions. |
| `offset(p, n)` | `getelementptr inbounds`, which counts in bytes times the size of a value. |
| `distance(p, q)` | The difference of the two addresses, divided by the size of a value. |
| Pointers to `usize` and back | `ptrtoint` and `inttoptr`. |
| `+ - *` | The plain instructions, which wrap. They never get LLVM's `nsw` or `nuw`. |
| `next(i)` | `add nsw` or `add nuw`, by the sign of the type: the counter of a `for` never overflows. |
| `overflows(a + b)` | `llvm.sadd.with.overflow` and its relatives. |
| Float to integer | `llvm.fptosi.sat` and `llvm.fptoui.sat`, which clamp and turn NaN into 0. |
| `assert` | A jump to a block that calls `crust_rt.panic` with the finished message. |

**Structs and tuples.** The layout says how a value is passed around:

| `ValueKind` | Argument | Result |
|---|---|---|
| `Nothing` | none | `void` |
| `Scalar` | itself | itself |
| `Pair` | two arguments | both in registers, as `{ double, double }` |
| `Memory` | a pointer to a copy, which belongs to the called function | written through a pointer from the caller, marked `sret` |

A temporary value that is passed in memory isn't copied, since nothing else uses it. Copies for arguments get
lifetime markers, so that they can share their place on the stack. Assignments of values in memory use `memmove`,
because in `*p = *q` both can be the same. LLVM replaces it where it sees that they can't.

**Constants and global variables.** `constants.rs` writes every value into a list of bytes, at the places that the
layout says, and remembers where addresses belong. LLVM gets a packed struct of the bytes and the addresses in
between, such as `<{ ptr @crust.TABLE, [8 x i8] c"\03…" }>` for a slice. Numbers keep their LLVM type, and memory
full of zeros is `zeroinitializer`, which takes no space in the file.

| Crust | LLVM |
|---|---|
| `static mut` | `internal global` |
| `static` | `internal constant`, which is read-only memory |
| `const` that is in memory, texts | `private unnamed_addr constant`, so that equal ones can be the same |

Each of them has an unused byte behind it; [why](#the-end-of-a-variable).

**Addresses.** Only where a program reads or writes memory is LLVM told that it exists (`inbounds`). The address
`&p.x` alone promises nothing about `p`, which may dangle.

**Names.** Functions written in Crust are called `crust.` and their path, which starts with the name of the project:
`crust.viewer::shapes::Circle::area`. In a program that is a single file it is only `crust.Circle::area`. Global
variables have the same kind of names. Functions of the runtime are called `crust_rt.name`, so a function called
`exit`, `memcpy` or `panic` doesn't clash with either. C functions keep their names. `main` is the C function `main`
itself, where the program starts. It returns 0 if the source gives it no result.

**C functions** follow the Windows x64 rules. For the types of this milestone, only `bool` needs care: it is
passed as a whole byte that is 0 or 1.

**The runtime.** Each of its functions is only in programs that need it.

| Function | What it does |
|---|---|
| `crust_rt.panic(text, length)` | Writes the message to the standard error stream and calls C's `exit(101)`, which also prints whatever the program still had buffered. |
| `crust_rt.panic_numbers(text, length, number, length, number, length)` | The same with two numbers in the message, as in `index 5 is out of bounds for length 3`. The text has the three parts around them. |
| `crust_rt.text_equal(text, length, text, length)` | Whether two texts have the same bytes. |
| `crust_rt.is_char_start(text, length, at)` | Whether a character starts at this byte, or the text ends there. |

The two that end the program are marked `cold` and `noinline`, so LLVM moves the calls out of the way of the normal
path.

**Checks** are only in debug and dev builds. In a loop such as `while i < b.used { … b.items[i] … }` LLVM can't know
that the index is always in range, and with a check for each value it wouldn't vectorize the loop.

**Promises to LLVM.** Parameters and results of Crust functions are marked `noundef`, since they always have a
value, and pointers also `nonnull`. An enum that uses null for a variant isn't `nonnull`, and what is passed beside
its pointer isn't `noundef`, because the empty variant has no value there. Pointers to the memory of an argument or
a result are also `noalias`, `writable` and `dereferenceable`, since nothing else uses that memory during the call.
C functions get none of this. Two things are never promised: that a pointer leads to memory (`dereferenceable`),
because it may dangle while nobody uses it, and that memory doesn't change because a `*const T` leads to it
(`readonly`), because other pointers may change it.

**`restrict`** lets LLVM keep values in registers, move them out of loops and vectorize. A `restrict` parameter gets the
attribute `noalias`, which makes the same promise, but only if LLVM can't confuse the pointer with another one. A pointer
that gets to memory, becomes a number or is compared with a pointer from elsewhere gets nothing (see
[MIR](mir.md#origins)). This program is right, and returns 5. With `noalias` it would return 1, as it does in C with
`clang -O1`:

```c
static int number;
static int f(int *restrict p) { *p = 1; if (p == &number) *p = 5; return *p; }
int main(int argc, char **argv) { return f(&number + argc - 1); }
```

LLVM turns the second write into one to `number`, because the addresses are equal there. That is no longer a write
through `p`, so `*p` is still 1. In a loop, the same happens with `p <= q && p >= q`, and with a comparison in a function
that is called.

Of a slice or a text, only the pointer is `noalias`. Declarations of C functions get nothing. `--ignore-restrict` leaves
all of this out, except for the memory of arguments and results, which has nothing to do with it. If a wrong result
disappears with it, a promise is wrong.

## Invariants

- LLVM's verifier runs on every module before the optimizer. A failure is a mistake in the compiler.
- Functions never get `mustprogress`, so a loop without an end stays a loop.
- Functions are marked `nounwind`, since panics end the program, and `uwtable`, so that debuggers and
  Windows can walk the stack.
- The same input gives the same object file, byte for byte.
- Debug information changes no instruction in optimized builds. In debug builds, a function also stores the addresses of
  its parameters that are in memory, because debuggers wouldn't find them later.

## Optimization

The whole program is one LLVM module, and every function except `main` is internal to it. LLVM therefore
sees every call, as with link-time optimization in C.

| | Debug | Dev and release |
|---|---|---|
| Passes | `default<O0>` | the steps below |
| Machine code | fast to generate | fast to run |

In dev and release builds, `optimize` in `llvm.rs` runs these steps:

1. Variables get registers, and values that are calculated twice are only calculated once
   (`function(sroa,early-cse)`). This leaves out variables whose address goes somewhere else, such as to a function. Now
   LLVM knows which arguments are constants, before it decides what to inline. It doesn't know those yet that come out of
   another function, or are in a struct whose address goes somewhere else.
2. Small functions are inlined, before their loops are optimized (`cgscc(inline,function(sroa,early-cse))`), and equal
   copies are merged. See "Two copies of one value".
3. If calls wait because of `restrict`, there is a first round (`thinlto-pre-link<O3>,function(slp-vectorizer)`). Then
   they are released, and step 2 runs again. See "Mistakes of LLVM with `noalias`".
4. LLVM's usual order, with inlining and vectorization (`default<O3>`).

A call that waits is marked `noinline`. The mark is copied with the call, so copies in functions that were inlined are
released as well.

### Two copies of one value

```crust
fn largest(b: *const Buffer, best: *i32) {
    let mut i = 0;
    while i < b.used { if b.items[i] > *best { *best = b.items[i]; } i += 1; }
}
```

LLVM's usual order optimizes a function before inlining it. It keeps `*best` in a register while this loop runs, and also
writes it to memory. If the function is then inlined and `best` leads to a variable of the caller, the variable gets a
register of its own. Now there are two registers that always hold the same number. But the next number of each one is
calculated from its last one, so they look different to LLVM, and it doesn't vectorize the loop.

If functions are inlined first, there is just one register from the start. Copies can still come from the program itself,
or from calls that are inlined later. `merge_copies` finds those. In LLVM's code, a value that changes in a loop is a phi:
it lists where the program can come from, and the value for each way.

- `merge.rs` starts by taking all phis for equal, and tells apart those with a different input until nothing changes any
  more. What is left is equal, also if two phis depend on themselves or on each other.
- Only phis of the same block, type and flags are compared. Any other value is equal only to itself.
- The time grows only a little faster than the number of inputs, whatever the program looks like: at most like
  `n (log n)²`. For the shapes that we tried, 16 times as many took up to 25 times as long.
- The first phi of each group replaces the others.

This only finds values that are equal by the way they are calculated. So it can't merge two that are equal by chance, or
because of something that only the programmer knows.

**What gets slower.** Inlining first changes what LLVM's later steps see. Four kinds of loops lose by that:

- Matrix multiplication with 60 or 64 columns that are known while compiling. The whole row is in 16 vectors, and the
  processor has 16 registers for them. LLVM then moves one value to memory and back in each round.
- A product of 4 x 4 matrices that a function without `restrict` writes through a pointer. LLVM unrolls its loops later
  than before, and then misses some values that it has already read. With `restrict`, it is twice as fast, and nothing
  gets lost.
- A product of 4 x 4 matrices, returned or written through a pointer, if both matrices are nearly the same in each
  round. It takes up to 2.5 times as long. If at least one of them is new in each round, a returned product is as fast as
  before.
- A cipher whose function returns blocks of 64 bytes takes 10% longer. We don't know the reason.

### Mistakes of LLVM with `noalias`

Programs that use `noalias` run into mistakes of LLVM 23.1. Two things are switched off for that. Both also go wrong in
C.

**`argpromotion`** passes what a pointer leads to instead of the pointer. If a function calls itself with the same
pointer, it gets the value from the start again, although the memory has changed since then. This returns 160, but 20
with `clang -O3`:

```c
static int numbers[2] = {10, 10};
static void twice(int *a, int **b, int n) { **b = (*a + *a) & 1023; if (n > 0) twice(a, b, n - 1); }
int main(int argc, char **argv) { int *p = &numbers[argc - 1]; twice(p, &p, 3); return numbers[0]; }
```

**`noalias` after inlining.** When LLVM copies a function into another one, it turns `noalias` into notes at each use of
memory. In a loop, it then takes them for a promise about all rounds, although pointers of different rounds may lead to
the same memory. This returns 10, but 2 with `clang -O2`:

```c
static void step(const int *restrict from, int *restrict to, long long k) { to[0] = 1; to[k] += from[0]; }
int main(int argc, char **argv) {
    int a[4] = {0}, b[4] = {0}, *from = a, *to = b, *old;
    for (int i = 0; i < argc + 9; i++) { step(from, to, argc - 1); old = from; from = to; to = old; }
    return *from;
}
```

So LLVM must not make these notes (`-enable-noalias-to-md-conversion=false`), and forgets `noalias` when it inlines a
function. It has to use the promise before that. A call of a function with a `restrict` parameter that is `noalias`
therefore has to wait: it isn't inlined in a first round, `thinlto-pre-link<O3>`, which is made to come before another
one. This round leaves out the vectorization of loops, but not that of code without loops (`slp-vectorizer`), because
LLVM couldn't see any more that this is allowed once the function is inlined. After it, these calls are inlined like
others. The memory for a large argument or result is `noalias` too, but that is no reason to wait: with data that
changes, waiting rarely makes a program faster, and some much slower.

A call doesn't have to wait if the caller promises the same: each `noalias` parameter gets a pointer that comes from a
`noalias` parameter of the caller, and no other argument comes from that one too. If no call has to wait, there is no
first round. All of this only matters for speed, not for the result.

### The end of a variable

After comparing two pointers, LLVM may use one in place of the other, even if they lead to different variables: the end
of one can be the start of the next one. A change through the wrong one gets lost, and reading through it gives anything.
This returns 0, but 1 with `clang -O1`:

```c
static long a[4], b[4];
static int lost(long *p, long *end, long *first) {
    *p = 1;
    if (p == end) *p = *first + 5;
    return p == end && *first != 6;
}
int main(int argc, char **argv) {
    return lost(b + argc - 1, a + 4, b) || lost(a + argc - 1, b + 4, a);
}
```

So nothing of a Crust program stands right behind a global variable, a constant or a text. LLVM only did this with
addresses that are constants. Local variables and the memory of arguments came out right in all tests, so they have no
such byte.

### What LLVM still gets wrong

The loop vectorizer of LLVM 23.1.7 crashes on some loops in which a variable takes over the value of a
second one every round, that one the value of a third, and so on. The compiler then ends without a message, in dev and
release builds. `clang -O2` crashes on this C function too, but not if `x` and `y` are declared in the other order:

```c
int f(int n, long long a, long long b, int *q, int *first) {
    int sum = 0, i = 0;
    int *y = q + a, *x = first;
    long long k = b;
    do {
        int *next = q + k;
        sum += *x;
        x = y;
        y = next;
        k = (i & 1) == 0 ? a : b;
    } while (i++ != n);
    return sum;
}
```

It is rare: 1 of 300 optimized builds of random programs with 100 functions each. LLVM has no switch that turns off only
this. So far, the only help is to write the loop in another way.

`--cpu` takes `x86-64`, `x86-64-v2`, `x86-64-v3`, `x86-64-v4` or `native`. The default is `x86-64-v3`, which
has AVX2. Other names are refused here, because LLVM would end the compiler.

## Debugging

`crust build` adds debug information in CodeView, the format of Microsoft's tools. The linker collects it in a `.pdb`
beside the program, which only has the name of that file in it. `crust run` leaves it out, because it takes long and
nobody debugs a program that is started right away. `--dump=llvm-ir` leaves it out too, because it would hide the code.

**Steps.** Each instruction has the line and the [scope](mir.md#scopes) of the MIR that it comes from. There are no
columns: with them, Visual Studio stops several times in one line. What a function does before its first line has no
line at all, so a breakpoint stops when the parameters are in their places. LLVM looks at all scopes around an
instruction, so deeper than 500 they are no longer nested: a function with more than 500 `let` in one block shows
the variables of the last ones a little early.

**Types** look like those of C++, because that is how debuggers read them and evaluate what somebody types in:

| Crust | For the debugger |
|---|---|
| `i32`, `u8`, `f64`, `bool`, `char` | `int`, `unsigned char`, `double`, `bool`, `char32_t` |
| `*const T` | `const T*` |
| `[T; 4]` | `T[4]` |
| `[T]` behind a `*T` or `*const T` | `slice<T>`, `const_slice<T>`, with the fields `data` and `len` |
| `str` | `str`, with the same fields |
| `(A, B)` | `tuple<A, B>`, with the fields `_0` and `_1` |
| a struct | itself, with its fields at the places that the layout says |
| an enum without fields | itself |
| any other enum | a struct with a `tag`, and one struct for each variant with fields. They all lie at the same place. |
| an enum that uses null for a variant | the same without a `tag` |

Names that are words of C++, such as `operator` or `new`, get a `_` at the end. Visual Studio couldn't read them, and
would then ignore all display rules of the type. A name with more than 400 letters is cut off, and gets the number of
the type instead: `Long<19>`. `()` is called `tuple<>`, which no struct can be. No two types have the same name.

A struct can lead to itself through a pointer. So each type with fields starts as a placeholder, and is replaced when
all others are known. Each has an id of its own, because LLVM keeps equal descriptions only once: if two became equal
by such a replacement, it would free one that is still needed.

**Display rules** make Visual Studio show an enum as it is written, such as `Number(4.25)`, a slice as a list, and a
`str` as text. `visualizers.rs` writes them as a `.natvis` file, which the linker stores inside the `.pdb`. Other
debuggers show `tag` and the structs. If the pointer that tells the variants apart is more than 50 structs deep inside,
there is no rule, because the length of all rules would grow with the square of the source.

**Visual Studio** looks at the name of the compiler. Only if it starts with `clang LLVM` does it expect parameters
where LLVM puts them, which matters for `str`, slices and larger structs. So the name is
`clang LLVM (crust VERSION)`.

In a debug build, all variables are in memory, and can be seen from their `let` to the end of the block. The closing
brace of a function still belongs to its last `let`, so all variables of the function can be seen there. In an optimized
build, some are in registers or gone, and functions are copied into others.

## Cost

Generating IR is one walk over the MIR and over the bytes of all globals. Nearly all the time of a build is spent
inside LLVM. Debug information adds 45 to 60 % to that in a debug build and about 20 % in a release build. Linking
takes 40 ms longer, since the linker always collects what it knows about C's library too.

## Example

```crust
fn add(a: i32, b: i32) -> i32 { a + b }
fn main() -> i32 { add(40, 2) }
```

In a debug build, `add` becomes:

```llvm
define internal noundef i32 @crust.add(i32 noundef %0, i32 noundef %1) #0 {
start:
  %2 = alloca i32, align 4
  %3 = alloca i32, align 4
  %4 = alloca i32, align 4
  %5 = alloca i8, align 1
  store i32 %0, ptr %3, align 4
  store i32 %1, ptr %4, align 4
  br label %bb0

bb0:                                              ; preds = %start
  %6 = load i32, ptr %3, align 4
  %7 = load i32, ptr %4, align 4
  %8 = call { i32, i1 } @llvm.sadd.with.overflow.i32(i32 %6, i32 %7)
  %9 = extractvalue { i32, i1 } %8, 1
  %10 = zext i1 %9 to i8
  store i8 %10, ptr %5, align 1
  %11 = load i8, ptr %5, align 1
  %12 = trunc i8 %11 to i1
  br i1 %12, label %panic, label %bb1

panic:                                            ; preds = %bb0
  call void @crust_rt.panic(ptr @0, i64 47)
  unreachable

bb1:                                              ; preds = %bb0
  %13 = load i32, ptr %3, align 4
  %14 = load i32, ptr %4, align 4
  %15 = add i32 %13, %14
  store i32 %15, ptr %2, align 4
  %16 = load i32, ptr %2, align 4
  ret i32 %16
}
```

In a release build only the C function `main` is left, and all it does is return 42.
