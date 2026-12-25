# Breaking the promise of a `restrict`

Pointers may lead to the same memory, and the optimizer reckons with that. For a parameter with `restrict`, it doesn't:

> If a function accesses memory through a `restrict` parameter, and that memory is modified while the function runs,
> then every access to it in that time must be through that parameter.

This lets it keep values in registers and work on several elements at once. A forgotten `restrict` only costs speed.
A wrong one can give wrong results.

The promise also counts for everything that the function calls, and freeing memory counts as modifying it. It is about
the object that the parameter leads to, not about what the pointers in this object lead to. Memory that nobody modifies
can always be shared, and what isn't accessed doesn't count.

## Example

`by` leads to a part of `color`, and `scale` changes it while it still needs it:

```crust
struct Color { red: i32, green: i32, blue: i32 }

// Multiplies every part.
fn scale(restrict color: *Color, by: *const i32) {
    color.red *= *by;
    color.green *= *by;
    color.blue *= *by;
}

fn main() -> i32 {
    let mut color = Color { red: 2, green: 3, blue: 4 };
    let red = &color.red;
    scale(&color, red);
    color.blue
}
```

## Symptom

A debug build returns 16: after the first line, `*by` is 4. A release build returns 8, because it reads `*by` only
once. In general, a function works with old values, or a change gets lost.

## How to avoid it

Leave out the `restrict`. The function then reads the memory again whenever it could have changed. This returns 16 in
every build:

```crust
struct Color { red: i32, green: i32, blue: i32 }

fn scale(color: *Color, by: *const i32) {
    color.red *= *by;
    color.green *= *by;
    color.blue *= *by;
}

fn main() -> i32 {
    let mut color = Color { red: 2, green: 3, blue: 4 };
    let red = &color.red;
    scale(&color, red);
    color.blue
}
```

If a function is meant to use one fixed value, take it by value instead: `by: i32`. Then `color` can have its
`restrict`.

Before writing `restrict`, ask: can this memory be used some other way while the function runs, through another
parameter, a stored pointer, a global variable, a callback or another thread? If somebody modifies it, all of these
break the promise:

| Pattern | What goes wrong |
|---|---|
| `button.fire()`, where the callback changes the button | `restrict *self` keeps the old state |
| `connect(n, n)`: the same object twice | a change through one of them gets lost |
| `canvas.grow_all(canvas.selected)`: a pointer to a part of the object | the part changes in the middle of the work |
| A pointer to a global variable, while using that variable | one of the two sees an old value |
| Copying forward within one array, summing into an element of the same array | elements are read too early |
| `swap(x, x)`, `add(v, v, w)` | often nothing, but still undefined |
| Reading the same data twice, as in `dot(w, w)` | nothing, this is allowed |

What counts is the pointer that a calculation starts from: `q + (p - q)` is a use of `q`, although it has the address
of `p`.

## Where it helps

`restrict` is worth its risk where a loop writes to memory, and would have to read the same things again in every round:
the pointer and the length of a list, the size of a matrix, an input. It belongs on the parameter through which *those*
are read, such as `restrict *self` for a loop over `self.items`.

It changes nothing if the function only reads, if it uses no other memory, or if everything is read before the first
write. Often a local variable does the same without a promise: `let items = &self.items[0..self.used];` before the
loop.

## How to find it

The compiler reports the obvious cases: the same variable passed twice is an [error](../errors/E0317.md), and an
argument that was reached through another one is a [warning](../errors/W0002.md). For the others, build with
`--release --ignore-restrict`: the optimizer then uses no `restrict`, and the example returns 16 again. If a mistake
in the release build disappears like that, one of the promises is wrong.
