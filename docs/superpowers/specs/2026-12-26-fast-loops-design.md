# Fast loops without marks

Status: proposed on 2026-12-26. Belongs to section 4 of the [language design](2026-12-22-crust-design.md). Choices are
marked **[decided]** (by the owner) or **[proposed]** (by Claude, open to change).

It comes before [strict aliasing with a pass of our own](2026-12-25-strict-aliasing-design.md). That one is set aside,
and only comes back if a larger program shows that it is still needed. **[decided]**

## 1. Intent

```crust
while i < self.used { self.items[i] *= by; i += 1; }
```

This loop reads `used` and `items` again in every round, since `items` could lead to `used` itself. It is 5 times slower
than it could be, and appending bytes 86 times. The compiler isn't wrong: the code never says that the two don't
overlap.

Every attempt to prove it afterwards has gaps. Types say nothing about bytes or equal types. A check before the loop
only works if the range is known. So the language itself has to say it, at the places where it is known anyway.
**[decided]**

**Goals**

- Loops over lists, buffers and slices are as fast as with local variables, for every type, without a mark.
- Nothing is checked while the program runs, and no loop gets a second copy.
- One simple habit makes every loop fast: take what it needs before it starts.

**Not goals**

- Two plain pointers of which nothing is known. That stays the job of `restrict`.
- Loops that write a field in every round, such as a sum in `self.sum`. A local variable is the way.

## 2. Who knows it

| Where the knowledge comes from | What it covers | Section |
|---|---|---|
| `for` and slices | The pointer and the length are read once, because that is what the loop means. | 4 |
| Ownership | The fields of an object can't be changed through memory that it owns. | 5 |
| `restrict` | Everything else: only the author knows. | 4 of the language design |

Section 3 is separate from that. It repairs a weakness of LLVM that makes some loops slow although everything is known.

Measured by hand, in nanoseconds for 1,000 elements or one multiplication, with functions that aren't inlined. The
column of `for` was measured with loops over slices, before there was a `for`. The finished one is as fast (section 4):

| Loop | Today | `while` with ownership | `for` with ownership | By hand |
|---|---|---|---|---|
| Scale a list of `f64` | 370 | 80 | 80 | 75 |
| Append bytes | 865 | 10 | 10 | 10 |
| Add to a list of `usize` | 390 | 75 | 75 | 75 |
| XOR bytes into another buffer | 445 | 250 | 15 | 20 |
| `push` that may grow, or `extend` | 700 | 520 | 135 | 140 |
| A field that only some rounds use | 3,735 | 3,215 | 330 | 330 |
| Multiply 4 x 4 matrices, result returned | 13.4 | | 2.5 | 2.5 |
| Filter, half pass / most pass | 4,130 / 1,035 | 3,485 / 825 | 3,530 / 830 | 3,270 / 710 |
| Escape a text | 1,105 | 875 | 865 | 470 |
| Largest value into a field | 230 | 225 | 235 | 95 |

**A `while` loop stays slow if it**

- reads a field of a second object, as in `d.items[i] = s.items[i]`,
- reads a field only behind an `if`,
- calls a C function, or one that may change the object,
- writes a field in every round.

The first three get fast with a slice that is taken before the loop, the last one with a local variable. A compiler
message that points this out can come later. **[open]**

## 3. Merging equal copies **[decided]**

```crust
if x > *best { *best = x; }                    // in every round
```

LLVM often optimizes this function before it inlines it, and keeps `*best` in a register. If the caller passes the
address of a local variable, that variable gets a register as well. Now there are two copies of the same value. LLVM
changes the code of one of them, no longer sees that they are equal, and gives up on vectorizing. The largest of 4,096
numbers then takes 1,890 ns instead of 170. This happens without any mark, with `restrict`, and with values that our
pass keeps.

So this comes before LLVM's usual order:

1. **Tidy** each function lightly (`sroa` and `early-cse`), so that LLVM knows which arguments are constants. Nothing
   may rewrite comparisons yet.
2. **Inline** small functions, and tidy each one again. Only now can the caller's variable get a register.
3. **Merge:** values that are always equal become one.
4. Then LLVM does what it did before. Calls of functions with `restrict` still wait for the first round. After it, they
   are inlined, and the same merging runs again.

Calls of functions that return a large value waited for the end of step 3 at first, since that made a returned 4 x 4
matrix up to 2.6 times faster. But this only holds if both matrices are nearly the same in each round. In 32 programs
with data that changes, most take the same time without the wait. A cipher takes 10% longer, and a filter for pictures
only half as long. And with the wait, a loop in such a function had two copies again, and took 24 times as long. So
they don't wait any more.

**How it merges.** Only `phi` instructions are compared, and only those of the same block. Every other value is equal
only to itself. At first, all `phi`s of a block with the same type and flags are taken for equal. Then those with
different inputs are told apart until nothing changes. The inputs are matched by the block that they come from.
Comparing calculations as well found nothing more in any of the loops with two copies, and it is easy to get wrong.

**Measured** with the finished compiler, best of 21 starts:

- All loops with two copies are as fast as with one, which is up to 34 times as fast as before. Among them are two that
  Gemini expected to stay slow.
- Of 36 other loops and small programs, one got 3.5 times faster. Two with matrices got slower, by 21% and 7%, and one
  that draws pictures by 5%.
- A matrix multiplication with 8 to 100 columns got faster in 20 of 26 cases, by up to 2.1 times. Four stayed the same.
  The other two, with 60 and 64 columns that are known while compiling, got 26% and 18% slower.
- A product of two 4 x 4 matrices got 17 to 19% slower if the function writes it through a pointer. If the function
  returns it, it is as fast as before or faster, down to 0.7 times as long.
- That holds if at least one of the matrices is new each time. If only one number of the left one changes, and the
  product goes to other memory, it takes up to 2.5 times as long, returned or written. If it stays in a local variable,
  it takes 0.7 times as long.
- A tree of 1,000 objects, each with a matrix that depends on its parent, takes 0.8 times as long.
- A program of 11,000 lines got 23% smaller, and building it got faster: 9.5 seconds of computing time instead of 10.7
  for a release build, and 10.6 instead of 12.3 for a dev build.
- Merging later didn't work, since the copies look different by then. LLVM's own pass `newgvn` changes other things too,
  and made one program 47% slower.

**Why some matrices get slower.** With 64 columns, the step makes the loop tidier, and LLVM keeps the whole row in 16
vectors. The CPU has 16 registers for them, so none is left for anything else, and LLVM moves one value to memory and
back twice in each round. The small product is now unrolled after LLVM's pass that removes repeated reads, so 16 numbers
are read twice. A repair for that made other loops up to 2.8 times slower. With `restrict`, the small product is twice
as fast as before, with and without the step. So merging isn't the cause, and nothing is done about it here.

## 4. `for`, slices and the library

What follows `in` is evaluated once, before the loop. So the pointer and the length are values of the loop, and no write
can change them. This needs no pass and no rule. `for` itself is in 3.5 of the language design. **[decided]**

```crust
for x in &self.items { *x *= by; }
for (out, c) in zip(&target, text) { *out = *c ^ key; }
for x in &self.items[0..n] { ... }
self.items.extend(other);
```

- **`zip`** goes over two or more slices at once and stops at the end of the shortest one. It covers loops over several
  objects, and fields that only some rounds use. **[proposed]**
  It must have one counter for all of them. Made of one iterator for each slice, it has two places where the loop can
  end, and LLVM doesn't vectorize it: 4,096 bytes took 3,268 ns instead of 26. With one counter, an iterator in a
  library is as fast as a loop written by hand.
- **`extend`** makes room once and writes the length once. **[proposed]**
- **A loop that needs the index** takes slices first. That works for any pattern, such as `b[i - 1] + b[i + 1]`:

  ```crust
  let out = &d.items[0..d.used];
  let text = &s.items[0..out.len()];
  while i < out.len() { out[i] = text[i] ^ key; i += 1; }
  ```

- **`for i in 0..list.len()`** reads the length once, but `list[i]` still reads the list's pointer in every round. That
  is where ownership helps.
- Changing the length of a list inside a `for` over it stays undefined, as in 3.5 of the language design.

**Measured** with the finished compiler, on 2026-12-26: the twelve loops of section 2, and 17 others that count with
`usize`, `u32` and `i32`, up to the last number with `..=`, with `continue` and with labels. Each was written with `for`
and by hand, with data that changes, best of 5 to 11 starts:

- In release builds, `for` takes 0.8 to 1.07 times as long as by hand, and in dev builds 0.9 to 1.07 times. A loop with
  `continue` only takes 0.23 and 0.6 times as long, because by hand the counter is moved on in two places.
- In debug builds, it takes 0.5 to 1.05 times as long. Going through a slice has no checks of indexes, since there is
  nothing to check.
- An array of 4,096 numbers behind a pointer takes 1.9 times as long by value, because it is copied first, and 1.15
  times in a dev build. `for &x in &p.numbers` is as fast as by hand.
- Functions that calculate a whole value return it: `fn multiply(a: *const Mat4, b: *const Mat4) -> Mat4`.

## 5. Ownership **[proposed]**

> What a `Box` or a `Buffer` owns belongs to it alone, and never contains the owner itself.

So ownership always forms a tree. `Buffer<T>` is a new type in the standard library: a pointer to room for a number of
`T`, which it frees at the end. It doesn't know which elements are in use. `List`, `String` and hash maps are built on
it, and so are containers that people write themselves. Its memory always comes from the allocator, never from another
`Buffer`. What an arena hands out are plain pointers and slices. A struct with a plain `*T` gets nothing from this.

```crust
struct List<T> { items: Buffer<T>, used: usize }
```

### 5.1 What follows from it

A write through an owner, such as `self.items[i] = x`, can't change

- the object that the owner is in: `self.used`, and the pointer in `self.items`,
- the objects that own this one, as far as the path goes: in `a.b.items[i]` with a `b: Box<...>`, also every field of
  `a`,
- what an owner in another field of the same object owns: `self.flags[i]`.

The same holds the other way round: writing `self.used` changes no element.

**Only the part of the path behind its last plain pointer counts.** In a tree whose nodes know their parent,
`child.parent.children[k].value = 1` may well change `child.value`, since `child` lies in the memory that its parent
owns. `parent` is a plain pointer, so nothing follows for what is in front of it.

**The path has to go through the owner itself.** Nothing follows for a pointer that was taken from it earlier. The
memory could have a new owner since, for example after `replace`.

### 5.2 What doesn't follow

- **Other objects.** In `d.items[i] = s.items[i]`, the struct that `s` leads to could lie in the memory that `d` owns.
  `for`, a slice, or `restrict s` say more.
- **Plain pointers.** A `p: *u8` could lead to an element of the list, also if it was taken from the list itself.
- **Two elements** of the same list, unless their indexes surely differ, and two variants of an enum, which share their
  memory.
- **Calls** that may write the object, see 6.3.

### 5.3 What becomes undefined

One new entry for the list in section 5 of the language design:

> 12\. Two live owners whose memory overlaps, or a live owner in memory that it owns itself, directly or through others.
> An owner is live from when it gets its value until that is moved out, freed or overwritten.

Two owners would free the memory twice, which is undefined already. An owner inside itself is new. It needs pointers and
a mistake that also leaks the memory forever, such as swapping a node of a tree with its own child:

```crust
swap(node, &node.children[0]);        // the child's place now owns the memory that it is in
```

Copying the bytes of an owner is fine if the old one is never used or freed afterwards, since it isn't live any more.
That is what moving does, and what a list does when it grows.

## 6. The pass that rewrites loops **[proposed]**

Ownership only helps if something uses it. A pass on the MIR does, in dev and release builds:

```crust
let used = self.used;
if i < used {
    let items = self.items;
    while i < used { items[i] *= by; i += 1; }
}
```

### 6.1 What it does

- **It keeps values that were read,** and uses them instead of reading again: numbers, `bool`, `char`, pointers and
  slices, never whole structs or arrays.
- **It never moves, adds or removes a write.**
- **A write to exactly this place** makes its value known. A write to a part of it, or to something around it, makes it
  unknown.
- **A place depends on everything on the way to it:** for `(*(*p).next).a[i]`, that is `p`, `next` and `i`. If one of
  them could have changed, nothing is known about the place.
- **A read moves in front of a loop** only if the first round surely gets to it, and nothing could change it before. A
  check, a panic, an inner loop or a call on the way there means "not surely", unless the call is known to always come
  back. The loop is only turned around for this if a read then really moves.
- **Values that the loop writes** are kept too, even if only some rounds write them. The copies that this makes are
  merged in section 3.

### 6.2 When a kept value is still good

After each write, one of these has to say that it can't have changed the value. Otherwise it is read again.

1. **Place:** both are parts of the same object that can't overlap, such as two fields of a struct through the same
   pointer. Two variants of an enum do overlap.
2. **Ownership,** as in 5.1.
3. **`restrict`:** one of the two surely is in the object or the elements that a `restrict` parameter leads to, and the
   other one surely isn't reached from it. As in 4.1 of the language design, this ends at pointers that are stored in
   the object.

### 6.3 Calls

A call may write anything that the function and those it calls may write. For each function, the pass collects what it
writes and whether it always comes back. A C function writes everything. The functions with which a `Buffer` gets and
frees its memory are known: they only write the buffer itself and its memory.

### 6.4 LLVM

LLVM isn't told about ownership. The rule holds while the owner exists, and LLVM only knows "never", which goes wrong as
soon as memory is reused. Escaping a text could go from 870 ns to 470 if it knew. **[open]**

## 7. How we know that it's right

- **Merging:** the search is compared with a slow, simple one, and its results with random runs through random
  functions. Random programs with loops and copies print the same with and without it. Each condition in section 3 gets
  a test with a pair that must not be merged, and one with a pair that has to be: a program of Gemini's that looked for
  wrong results found none, but nothing was merged in it, so it showed nothing.
- **The pass:** with `--check-aliasing`, it does all of this, but where it leaves out a read, the program still does it
  and compares the bits. Every test program also runs this way. Random programs move owners between places, reuse freed
  memory, take pointers to elements, keep pointers to their parent, leave loops early and panic in the first round.
- **Mistakes are planted** on purpose for each reason in 6.2 and each point in 6.1. The tests have to find all of them.
- **Gemini** attacks each stage with programs of its own, which run unchanged.

For speed, the rules are those in section 4 of the strict aliasing design: compare the machine code first, align loops
and data, one program for each version, five starts, new data for every measured call.

## 8. Stages

Each one is finished, reviewed and measured before the next one starts. **[decided]**

1. **Merging,** which repaired something that was slow. It is built.
2. **A report of slow loops:** tried after merging, and left out. See below.
3. **`for`, `zip` and slices,** with milestone 3: `for` over ranges, slices and arrays in 3a, `zip` in 3c.
4. **`Box`, `Buffer`, `List` and `extend`, and the pass with entry 12,** with milestone 4.
5. **A larger program,** about 1,000 lines with lists and structs that hold them, measured as written and with values
   kept by hand. It shows whether more is worth it: the rule about types, inlining on the MIR, or following pointers.

Gemini suggests to measure the larger program before the pass is built. In all 12 loops measured, slices were as fast as
`while` with ownership, or faster. So the pass only pays off if programs have many `while` loops that go through fields.
**[open]** This can be decided when milestone 4 starts, since nothing before it depends on it.

**The report of slow loops** isn't built for programmers. LLVM can say which loops it didn't vectorize, and why, with
the line. It is a tool for building the compiler. **[decided]** Trials with 20 programs showed why it helps nobody else:

- A program with 206 lines gets 861 remarks, also about fast loops, and up to 7 for one line.
- Nearly all loops that it names there can't be vectorized at all: a lexer, a hash table, a simulation in steps.
- The largest of many floats and a hash get the same reason, though only the first one could be vectorized.
- It names the read that is repeated in every round, but not the write that is to blame.
- What it says about registers can mislead: with 64 columns, it reports fewer values in memory for the slower version.

To use it, build a copy of the compiler with `-pass-remarks=.*`, `-pass-remarks-missed=.*` and
`-pass-remarks-analysis=.*` in `LLVM_OPTIONS`, and a program with debug information. The reasons for a loop come right
before the line `loop not vectorized`, which has the loop's own position.

**Later: inlining on the MIR.** LLVM forgets `restrict` when it inlines a function, so such calls have to wait for a
first round today. If Crust inlined functions itself, its own pass could use `restrict` before LLVM sees the code, and a
part of that detour might go away. Nobody has tested this yet. It needs rules for what to inline, and debug information
for inlined code. **[open]**

**Passes of our own use facts that LLVM can't know,** such as `restrict`, ownership and fields. They don't bring code
into a form that one version of LLVM happens to like, because that depends on the size, the code around it and the
version. **[proposed]**

**Done** means, with the best of five starts:

- The loops in section 2 that "by hand" makes fast take at most 1.1 times as long with `for`, except filters, escaping
  and the largest value.
- `while` loops over one list take at most 1.1 times as long as with local variables.
- No loop takes more than 1.1 times as long as before, unless its machine code is the same, or it is one of the matrix
  loops in section 3.

## 9. Approaches

| Approach | Why, or why not |
|---|---|
| **`for`, ownership, `restrict`** | Each says what its author knows anyway. Works for every type. **[decided]** |
| A rule about types | Nothing for bytes and equal types, and new undefined behaviour in ordinary code. Set aside. |
| A check for overlap before the loop | Only works if the range is known, slows short loops, doubles the code. Rejected. **[decided]** |
| `restrict` on everything | A wrong one silently gives wrong results. Rust can do it, since its borrow checker proves it. |
| Following every pointer through the program | No rule and no mark, but one more call elsewhere can make a loop slow. |
| Rewriting every loop | Changes what correct programs do. |

## 10. Left to the builder

The names of files and functions, the limits for the first inlining, the methods of `Buffer`, and the text of messages.

What changes elsewhere: `docs/compiler/codegen.md` for the merging, `docs/compiler/mir.md` for the pass, a page for the
new undefined behaviour, and sections 4.5, 6.6 and 9 of the language design.
