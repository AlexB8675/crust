# Strict aliasing with a pass of our own

Status: set aside on 2026-12-26. First come [`for`, ownership and merging](2026-12-26-fast-loops-design.md), which need
no rule about types. This only comes back if a larger program shows that it is still needed. **[decided]** Section 3.6
and the stages here are replaced by the ones there.

Proposed on 2026-12-25. Belongs to section 4.5 of the [language design](2026-12-22-crust-design.md). Choices are marked
**[decided]** (by the owner) or **[proposed]** (by Claude, open to change).

## 1. Intent

A loop such as `while i < self.used { self.items[i] *= by; i += 1; }` reads `used` and `items` again in every round,
since each write could have changed them. That makes it about six times slower. C compilers solve this by strict
aliasing. LLVM's version of it gives wrong results when memory is reused, because it can only be told "these two never
overlap".

So the compiler gets a pass of its own that reorganizes the code before LLVM sees it. LLVM hears nothing about types,
and Crust decides what strict aliasing means. **[decided]**

**Goals**

- Loops over lists and other objects are as fast as with `restrict`, without a mark.
- Memory can be reused as any type at any time. Arenas and free lists need no barrier, no `launder` and no marker.
- The rule fits into one sentence, and a build can show where a program breaks it.

**Not goals**

- Telling LLVM about types.
- What LLVM does well already: vectorizing, moving calculations, removing checks.
- Two plain pointers to the same type, of which nothing is known. That stays the job of `restrict`.

## 2. The rule

> Memory may only be read as what it was last written as.

A write may always change what memory is. Only reads have to fit. That is the difference to C, where it depends on the
declared type of a variable, and where Clang gets reused memory wrong. The rule counts for each byte of memory by
itself.

### 2.1 Kinds **[proposed]**

Every value that isn't made of other ones has a *kind*. A read fits if its kind is the one of the last write.

| Kind | Types | Remark |
|---|---|---|
| Bytes | `u8`, `i8` | Fit everything: any memory can be read as bytes, and what was written as bytes can be read as anything. |
| Whole numbers | `i16` and `u16`, `i32` and `u32`, `i64` and `u64` | A sign makes no difference. |
| Sizes | `usize`, `isize` | Not the same as `u64`. Otherwise, a list of `u64` could overwrite its own length. |
| `f32`, `f64`, `bool`, `char` | | One kind each. |
| Pointers | one kind for each type that they lead to | `*T` and `*const T` are the same. |
| Tags | one kind for each enum | The number that says which variant it is. An enum that uses null has none: its pointer says it, and is an ordinary pointer. |

What counts is the type of the place that is written or read, not that of the value: the address of an array is a `*T`
if it is stored in one.

Structs, tuples, arrays, enums, slices and texts have no kind of their own. Reading, writing or copying one means to do
so with each value in it. In an enum, these are the tag and the values of the variant that it is. A slice is a pointer
and a size. Padding has no kind.

### 2.2 Fields **[decided]**

A value that is reached through its struct, as in `p.x` or `p.m[i]`, also belongs to that field. The same goes for
tuples and for the variants of an enum. If both the write and the read are done through a field, it has to be the same
field of the same struct. Copying a struct does so with each of its fields. A plain pointer such as `&p.x` fits every
field of its kind.

So writing `particle.id` can't change `list.used`, although both are a `usize`. Only the innermost struct counts: in
`circle.base.kind`, that is `kind` of `Base`. So a struct can start with another one, and be used through a pointer to
that:

```crust
struct Base { kind: u32 }
struct Circle { base: Base, radius: f32 }    // fine: `(circle as *Base).kind` is the same field
struct Square { kind: u32, side: f32 }       // not the same: `(square as *Base).kind` is undefined
```

### 2.3 What stays allowed, and what doesn't

Allowed:

- Arenas, free lists and pools: the write that starts a new object makes the memory what it is.
- Copying any memory as bytes, with a loop over `*u8` or with `memcpy`. What a C function writes counts as bytes.
- `x.to_bits()` and `f32::from_bits(n)` for numbers. They come with this, since `*(&x as *u32)` becomes undefined.

Undefined, although common in C:

- reading a number as another one through a pointer, such as an `f32` as a `u32`
- reading a pointer from memory as an address: `*(&p as *usize)`. `p as usize` is the way.
- storing pointers of any type through a `**u8`. They have to be read as `*u8` again, and can be converted then.
- structs that only have the same first fields, as in 2.2

Reading memory as something else becomes number 12 on the list of undefined behaviour, with a page.

### 2.4 Help **[proposed]**

1. `--ignore-types` builds a program as if there were no such rule. If a mistake disappears with it, the rule is broken.
2. `--check-aliasing` finds the place, see 3.5.
3. A warning for the plain mistake: reading `*(p as *T)` at once, if `p` leads to a kind that doesn't fit.

## 3. The pass

It runs in dev and release builds, on the MIR, after `simplify`, and later after generics are specialized. Debug builds
don't have it, so they always give the result as written.

### 3.1 What it does

It keeps a value that was read, and uses it instead of reading the same memory again:

```crust
while i < self.used { self.items[i] *= by; i += 1; }       // as written

let used = self.used;                                      // what the pass makes of it
if i < used {
    let items = self.items;
    while i < used { items[i] *= by; i += 1; }
}
```

- **What it keeps:** numbers, `bool`, `char`, pointers and slices, never whole structs or arrays.
- **Writes are never moved, removed or added.** That keeps the pass on the safe side of the rule: a read may skip an
  earlier write of another kind, but a write must never pass an earlier read.
- **A write to exactly this place** makes its value known. A write to a part of it, or to something around it, makes it
  unknown.
- **A place depends on everything on the way to it:** for `(*(*p).next).a[i]`, that is `p`, `next` and `i`. If one of
  them could have changed, nothing is known about the place.
- **Reading before a loop:** `while c { b }` becomes `if c { loop { b; if !c { break } } }`. A read moves in front of
  the loop only if the first round surely gets to it, and nothing could change it before. A check, a panic, an inner
  loop or a call on the way there means "not surely", unless the call is known to always come back. Otherwise, the
  program could read through a pointer that the check was there for. So dev builds, which have more checks, gain less in
  some loops.
- **Only where it helps:** a loop is only turned around if a read then moves in front of it. Turned around for nothing,
  a search tree took 12 to 19% longer.
- **From one round to the next,** a value that the loop itself writes is only kept if every round surely writes it. The
  exact rule is in 3.6.

### 3.2 When a kept value is still good

After each write, the pass asks whether a later read of the kept place could see it. No is enough from one of these:

1. **Place:** both are parts of the same object that can't overlap, such as two fields of a struct through the same
   pointer.
2. **Kinds and fields:** the rule in section 2 forbids the later read to see the write.
3. **`restrict`:** one of the two surely goes through a `restrict` parameter, and the other one surely doesn't. A
   pointer that may come from the parameter or not, as in `if c { p } else { q }`, says nothing.
4. **Unknown objects,** later: see stage 4 in section 5.

If none of them says no, the value is read again.

### 3.3 Calls

A call may write anything that the function and those it calls may write. For each function, the pass collects the kinds
and fields that it writes, and whether it always comes back, starting with those that call nothing. Functions that
call each other share one answer, and may not come back. A C function writes everything. A call that gets a `restrict`
parameter goes through it.

### 3.4 Small functions

`list.push(x)` in a loop reads `items` and `used` in every call. The pass can't keep them across calls, and LLVM inlines
the function too late. So small functions are inlined on the MIR first, if they aren't recursive. The scopes of the MIR
get the place of the call, so that a debugger still shows the function. The debug information has nothing for that yet,
so this is a piece of work of its own. Functions with `restrict` parameters stay calls, since LLVM needs the call for
them (6.6 of the language design).

### 3.5 Checking it

With `--check-aliasing`, the pass does all of this, but where it leaves out a read, the program still does it and
compares the bits. If they differ, it ends with the place in the source: the program breaks the rule or a `restrict`, or
the pass is wrong. LLVM isn't told about `restrict` in such a build, since it would leave out the same reads again.
Every test program also runs this way.

It only finds what made a difference in this run. A program can break the rule in a place where the pass had no use for
it.

### 3.6 Values that are kept twice **[proposed]**

A kept value can make a loop much slower:

```crust
if x > *best { *best = x; }                                // in every round
```

Where the function is inlined and `best` leads to a local variable, LLVM keeps that variable in a register by itself.
Then there are two copies of the same value, the pass's and LLVM's. LLVM doesn't see that they are always equal,
calculates both, and often can't vectorize the loop. With `f64`, a program with such a loop took 18% longer. With `i32`,
the loop took 15 times as long, and counting some of the values 20 times.

- **The pass** keeps such a value from one round to the next only if every way back to the start of the loop goes
  through a write to exactly this place, and nothing makes the value unknown after that write. A `continue` is a way
  back too, and an inner loop counts as one that may run zero times. If an inner loop writes the place, the same has to
  hold there. What the loop doesn't write isn't affected.
- **Measured:** with this, nine loops, with the largest value, a sum and a count of three types, were as fast as
  written. Values that every round writes, such as a sum, gave the same machine code. Where a round could skip the
  write, keeping it was 36 times slower with `continue`, and 21 times with an inner loop.
- **What that costs:** pushing only the values above a limit to a list takes 5% longer than with the length kept if half
  of them are pushed, and 18% if nearly all are. Both are still faster than as written.
- **`restrict` has the same problem today,** since LLVM then makes both copies by itself. Here, the copies have to be
  merged right after the functions with `restrict` are inlined, before anything else runs. In a trial with LLVM's pass
  `newgvn` in that place, the loop with `i32` went from 1,910 ns to 104. LLVM has that pass switched off by default, so
  a small one of our own does it. It treats all `phi` and `select` of the same block and type as equal, and splits them
  up until each group really has equal inputs, matched by the block that they come from. It leaves out values that are
  undefined, and keeps no promise that only one of two merged values had. It also has to work if functions are inlined
  through several levels. This is a change of its own, and comes before everything else in stage 2.
- **What doesn't work:** `newgvn` at the end. By then, the two copies look different, and the loop wasn't vectorized.

## 4. How we know that it's right

The trial of this pass gave no wrong result in about 20,000 random functions, and still had four mistakes. So:

- Random programs reuse memory as other types, follow pointers that are stored in memory, leave loops early, and use
  neighbouring values. They also panic in the first round, change pointers and indexes on the way to a value, and write
  parts of one. Each runs as a debug build, as a release build, and with `--check-aliasing`.
- Mistakes are planted on purpose in the pass, one for each reason in 3.2 and for each part of 3.1 and 3.3. The tests
  have to find every one of them.
- Gemini attacks each stage with programs of its own, which run unchanged.

Speed needs the same care. Two loops that seemed slower with the trial had the same instructions, only at another
address: a loop of 22 bytes takes 24% longer if it crosses a 64-byte boundary. A sum took 97 ns instead of 52, only
because its data began 16 bytes later. And a benchmark with the same data in every run made something look three times
slower that costs 5%, since the processor had learned the data by heart. So:

- The machine code is compared first. If it is the same, there is no difference.
- Loops and data are aligned to 64 bytes in all versions that are compared.
- Each version is a program of its own. One `restrict` changes the order of LLVM's passes for the whole program.
- Each program is started at least five times, and gets new data for every call that is measured. The best and the
  middle time are reported.
- Whether our own programs should get aligned loops is a separate question. **[open]** LLVM's option for it is
  experimental and only exists for x86.

## 5. Stages

Each one is finished, reviewed and measured before the next one starts.

1. **A larger program,** about 1,000 lines with lists and structs that hold them, written before anything is tuned for
   it. It is measured as written, and with values kept by hand wherever the pass could do it. That shows the most that
   the pass can give. If it is less than 5%, the owner decides whether to go on.
2. **The rule and the pass:** sections 2 and 3 without 3.4. The merging in 3.6 comes first, since `restrict` needs it
   today.
3. **Inlining on the MIR** (3.4), measured with that program.
4. **Following pointers** through the whole program, to know which variable or block of memory they can lead to. In a
   trial, this told "never the same memory" apart from "perhaps", also for equal types. The pass uses it as a reason in
   3.2, and LLVM may be told, since it holds in both directions. It is a lot of work, so it only starts if the
   measurements up to then show loops that it would help.
5. **Checking for overlap before a loop,** for bytes and equal types in arenas, if the measurements still show a need.

**Done** means, with the best of five runs:

- The loops over lists, particles and matrices from 4.3 of the language design take at most 1.1 times as long as with
  `restrict`.
- The larger program reaches at least half of what keeping values by hand gives.
- No loop takes more than 1.1 times as long as before, unless its machine code is the same. That includes the loops in
  3.6.

Known so far, from trials by hand: scaling a list in an arena took 60 ns instead of 321, filling one 60 instead of 399,
and particles 245 instead of 1,300. But only 3 of 24 loops as written gained, and five small whole programs nothing,
since LLVM inlined everything there.

## 6. Approaches

| Approach | Why, or why not |
|---|---|
| **A pass that reorganizes the code** | Uses only the direction that is right. LLVM's mistakes with types can't happen. **[decided]** |
| Telling LLVM about types | 1 in 90 random functions was wrong, and it stayed wrong when told only until vectorization. |
| A marker where memory is reused | A forgotten one gives wrong results in arenas. |
| All pointers as one kind | Simpler, but writing to a list of pointers could change the list itself. |
| Only `restrict` | A forgotten one is slow, and nothing shows it. It stays for what can't be known otherwise. |

## 7. Left to the builder

Limits for inlining, the names of files and functions, how sets of kinds are stored, and the exact text of messages.

What changes elsewhere: tests that read memory as another type, the pages on undefined behaviour,
`docs/compiler/mir.md`, and sections 4.5, 5 and 6.8 of the language design.