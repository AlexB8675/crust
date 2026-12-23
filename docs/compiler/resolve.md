# Name resolution (`crust_resolve`)

## Purpose

Finds out what every name refers to: a variable, a parameter, a function or a struct. It also checks that every
type exists. The syntax tree stays as it is; the answers go into a table.

## Data structures

| Type | What it is |
|---|---|
| `FnId` | A function, numbered in source order. Those in `extern` and `impl` blocks count too. |
| `AdtId` | A struct, numbered in source order. The name stands for "algebraic data type" and will cover enums too. |
| `Resolution` | What a name refers to: `Local`, `Fn`, `Adt`, or `Error` when that has already been reported. |
| `Resolutions` | The functions and structs, the answer for every name used as an expression or a type, and `main`. |
| `Scopes` | The variables visible at one point of a function. |

## Invariants

- Every `ExprKind::Path` and every `TypeExpr::Name` that isn't a built-in type has an entry in `names`. For
  `Point::new`, it says what `Point` is. The type checker looks up `new`, since members belong to types.
- `Resolution::Local` holds the `NodeId` of the `let` or parameter that defines the variable.
- `functions(file)` lists functions in the order of their `FnId`s, and `structs(file)` does so for structs.
  Lowering relies on both.
- `Resolution::Error` always means that an error has been reported. A function that is defined twice, or
  whose signature has a syntax error, resolves to it, so calls to it cause no further errors.

## Algorithms

1. **Collect all structs and functions**, so they can be used before they are defined. They share one set of names,
   since `Meters(1.0)` looks like a call. The functions of an `impl` block belong to its struct and don't clash with
   others. `impl` works only for structs of the program (E0211).
2. **Walk each body** with a stack of scopes. A `let` becomes visible after its own value, so
   `let x = x;` reads the earlier `x`.

`Scopes` keeps one hash map of visible names and a list of definitions, each with what the name meant
before. Leaving a scope undoes its definitions in reverse. A lookup is therefore one hash lookup, however
deep the nesting, and the whole stage takes time proportional to the file.

**Suggestions** compare the unknown name with every visible one by edit distance: the number of letters to add,
remove or replace, or of neighbours to swap. A name is suggested when at most a third of the longer one has to
change. Locals come before functions, and the one defined first wins a tie. The type checker uses the same search
for members. The work for this is limited: after about 50 million compared letters in one file, further unknown
names get no suggestion.

An unknown name is reported once per function, however often it is used. If it is called, it is reported
once per file, since the most likely mistake is a single missing declaration.

## Example

```crust
fn f(total: i32) {
    let total = total + 1;
    totl;
}
```

The `total` in the `let` refers to the parameter. `totl` is reported:

```
error[E0200]: unknown name `totl`
 --> example.crust:3:5
  |
3 |     totl;
  |     ^^^^ not found
  |
  = help: did you mean `total`?
```
