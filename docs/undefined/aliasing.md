# Breaking the aliasing rule

A function can rely on each of its pointers leading to different memory:

> If memory that a pointer parameter points to is modified while the function runs, it may only be accessed through
> that parameter. This does not apply when the parameter is marked `alias`, or to accesses through another parameter
> marked `alias`.

This is what lets the optimizer keep values in registers and work on several elements at once. The rule is about
parameters that are pointers, slices, `str`, or an enum with one of these and an empty variant. It also counts for
everything that the function calls, and freeing memory counts as modifying it. It isn't about local variables, and
memory that is only read can always be shared.

## Example

`by` leads to a part of `color`, and `scale` changes it while it still needs it:

```crust
struct Color { red: i32, green: i32, blue: i32 }

// Multiplies every part.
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

## Symptom

A debug build returns 16: after the first line, `*by` is 4. A release build returns 8, because it reads `*by` only
once. In general, a function works with old values, or a change gets lost.

## How to avoid it

Mark one of the two parameters with `alias`. The function then reads the memory again whenever it could have changed.
This returns 16 in every build:

```crust
struct Color { red: i32, green: i32, blue: i32 }

fn scale(color: *Color, by: *const alias i32) {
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

If a function is meant to use one fixed value, take it by value instead: `by: i32`.

For each pointer parameter, ask: can the memory it leads to be written some other way while this function runs,
through another parameter, a stored pointer, a global variable, a callback or another thread? These are the usual
places:

| Pattern | Without `alias` | Mark |
|---|---|---|
| `button.fire()`, where the callback changes the button | wrong result | `*alias self` |
| `connect(n, n)`: the same object twice | wrong result | either parameter |
| `canvas.grow_all(canvas.selected)`: a pointer into the object's own data | wrong result | `by: *alias Circle` |
| A pointer to a global variable, while using that variable | wrong result | the parameter |
| Copying forward within one array | wrong result | either parameter |
| Summing into an element of the same array | wrong result | either parameter |
| `swap(x, x)`, `add(v, v, w)` | right in practice, still undefined | either parameter |
| Reading the same data twice, as in `dot(w, w)` | always allowed | nothing |

`alias struct Node { ... }` marks every pointer to a type, which suits the nodes of graphs and lists.

What counts is the pointer that a calculation starts from: `q + (p - q)` is a use of `q`, although it has the address
of `p`.

## How to find it

The compiler reports the obvious cases: the same variable passed twice is an [error](../errors/E0317.md), and an
argument that was reached through another one is a [warning](../errors/W0002.md). For the others, build with
`--release --assume-alias`: the optimizer then doesn't use the rule, and the example returns 16 again. If a mistake in
the release build disappears like that, an `alias` is missing somewhere.
