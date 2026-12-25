# Strict aliasing with a pass of our own

Status: proposed on 2026-12-25. Belongs to section 4.5 of the [language design](2026-12-22-crust-design.md). Choices are
marked **[decided]** (by the owner) or **[proposed]** (by Claude, open to change).

## 1. Intent

A loop such as `while i < self.used { self.items[i] *= by; i += 1; }` reads `used` and `items` again in every round, since
each write could have changed them. That makes it about six times slower. C compilers solve this by strict aliasing. LLVM's
version of it gives wrong results when memory is reused, because it can only be told "these two never overlap".

So the compiler gets a pass of its own that reorganizes the code before LLVM sees it. LLVM hears nothing about types, and
Crust decides what strict aliasing means. **[decided]**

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
declared type of a variable and where Clang gets reused memory wrong.

### 2.1 Kinds **[proposed]**

Every value that isn't made of other ones has a *kind*. A read fits if its kind is the one of the last write.

| Kind | Types | Remark |
|---|---|---|
| Bytes | `u8`, `i8` | Fit everything: any memory can be read as bytes, and what was written as bytes can be read as anything. |
| Whole numbers | `i16` and `u16`, `i32` and `u32`, `i64` and `u64` | A sign makes no difference. |
| Sizes | `usize`, `isize` | Not the same as `u64`. Otherwise, a list of `u64` could overwrite its own length. |
| `f32`, `f64`, `bool`, `char` | | One kind each. |
| Pointers | one kind for each type that they lead to | `*T` and `*const T` are the same. An `Option` of a pointer is one too. |
| Tags | one kind for each enum | The number that says which variant it is. |

Structs, tuples, arrays, enums, slices and texts have no kind of their own. Reading or writing one means to do so with each
value in it. A slice is a pointer and a size.

### 2.2 Fields **[proposed]**

A value that is reached through its struct, as in `p.x` or `p.m[i]`, also belongs to that field. If both the write and the
read are done through a field, it has to be the same field of the same struct. A plain pointer such as `&p.x` fits every
field of its kind.

So writing `particle.id` can't change `list.used`, although both are a `usize`. Only the innermost struct counts: in
`circle.base.kind`, that is `kind` of `Base`. So a struct can start with another one, and be used through a pointer to that:

```crust
struct Base { kind: u32 }
struct Circle { base: Base, radius: f32 }    // fine: `(circle as *Base).kind` is the same field
struct Square { kind: u32, side: f32 }       // not the same: `(square as *Base).kind` is undefined
```

### 2.3 What stays allowed

- Arenas, free lists and pools: the write that starts a new object makes the memory what it is.
- Copying any memory as bytes, with a loop over `*u8` or with `memcpy`. What a C function writes counts as bytes.
- `x.to_bits()` and `f32::from_bits(n)` for numbers. They come with this, since `*(&x as *u32)` becomes undefined.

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

- A write to the same place makes its value known, so that isn't read again either.
- `while c { b }` becomes `if c { loop { b; if !c { break } } }`. A read moves in front of a loop only if the first round
  surely does it, before anything could change it. So the program never reads memory that it wouldn't have read.
- Writes are never moved, removed or added. That keeps the pass on the safe side of the rule: a read may skip an
  earlier write of another kind, but a write must never pass an earlier read.

### 3.2 When a kept value is still good

After each write, the pass asks whether a later read of the kept place could see it. No is enough from one of these:

1. **Place:** both are parts of the same object that can't overlap, such as two fields through the same pointer.
2. **Kinds and fields:** the rule in section 2 forbids the later read to see the write.
3. **`restrict`:** one of the two is reached from a `restrict` parameter, and the other one isn't. What is reached from it
   is known from `origins.rs`, which has to say "surely" here, not "possibly".
4. **Unknown objects,** later: see stage 3 in section 5.

If none of them says no, the value is read again. If a pointer on the way to the place changes, it is a different place.

### 3.3 Calls

A call may write anything that the function and those it calls may write. For each function, the pass collects the kinds
and fields that it writes, starting with those that call nothing. Functions that call each other share one set. A C
function writes everything.

### 3.4 Small functions

`list.push(x)` in a loop reads `items` and `used` in every call. The pass can't keep them across calls, and LLVM inlines the
function too late. So small functions are inlined on the MIR first, if they aren't recursive. The scopes of the MIR get
the place of the call, so that a debugger still shows the function. Functions with `restrict` parameters stay calls, since
LLVM needs the call for them (6.6 of the language design).

### 3.5 Checking it

With `--check-aliasing`, the pass does all of this, but where it leaves out a read, the program still does it and compares
the bits. If they differ, it ends with the place in the source: either the program breaks the rule, or the pass is wrong.
Every test program also runs this way.

## 4. How we know that it's right

The trial of this pass once passed 112,000 random functions and still had four mistakes. So:

- Random programs reuse memory as other types, follow pointers that are stored in memory, leave loops early, and use
  neighbouring values. Each runs as a debug build, as a release build, and with `--check-aliasing`.
- Mistakes are planted on purpose in the pass, one for each reason in 3.2 and for each part of 3.1 and 3.3. The tests have to
  find every one of them.
- Gemini attacks each stage with programs of its own, which run unchanged.

## 5. Stages

Each one is finished, reviewed and measured before the next one starts.

1. **The rule and the pass:** sections 2 and 3 without 3.4.
2. **A larger program,** about 1,000 lines with lists and structs that hold them, written before anything is tuned for it.
   Then inlining on the MIR (3.4), measured with it.
3. **Following pointers** through the whole program, to know which variable or block of memory they can lead to. In a
   trial, this told "never the same memory" apart from "perhaps", also for equal types. The pass uses it as a reason in
   3.2, and LLVM may be told, since it holds in both directions.
4. **Checking for overlap before a loop,** for bytes and equal types in arenas, if the measurements still show a need.

**Done** means:

- The loops over lists, particles and matrices from 4.3 of the language design take at most 1.1 times as long as with
  `restrict`.
- The larger program gets faster. If it doesn't, the owner decides whether stage 3 is worth it.
- No loop gets clearly slower, unless its code is the same and only lies elsewhere in memory.

Known so far, from trials by hand: scaling a list in an arena took 60 ns instead of 321, filling one 60 instead of 399, and
particles 245 instead of 1,300. But only 3 of 24 loops as written gained, and five small whole programs nothing, since LLVM
inlined everything there.

## 6. Approaches

| Approach | Why, or why not |
|---|---|
| **A pass that reorganizes the code** | Uses only the direction that is right. LLVM's mistakes with types can't happen. **[decided]** |
| Telling LLVM about types | 1 in 90 random functions was wrong, and it stayed wrong when told only until vectorization. |
| A marker where memory is reused | A forgotten one gives wrong results in arenas. |
| Only `restrict` | A forgotten one is slow, and nothing shows it. It stays for what can't be known otherwise. |

## 7. Left to the builder

Limits for inlining, the names of files and functions, how sets of kinds are stored, and the exact text of messages.

What changes elsewhere: tests that read memory as another type, the pages on undefined behaviour, `docs/compiler/mir.md`,
and sections 4.5, 5 and 6.8 of the language design.
