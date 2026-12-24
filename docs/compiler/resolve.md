# Name resolution (`crust_resolve`)

## Purpose

Finds out what every name refers to: a variable, a parameter, a function, a struct, an enum, a constant or a global
variable. It also checks that every type exists. The syntax tree stays as it is; the answers go into a table.

## Data structures

| Type | What it is |
|---|---|
| `FnId` | A function, numbered in source order. Those in `extern` and `impl` blocks count too. |
| `AdtId` | A struct or an enum, numbered in source order. The name stands for "algebraic data type". |
| `ConstId`, `StaticId` | A constant or a global variable, each numbered in source order. |
| `Resolution` | What a name refers to: `Local`, `Fn`, `Adt`, `Const`, `Static`, or `Error` when that has already been reported. |
| `Resolutions` | All items by their numbers, the answer for every name used as an expression or a type, and `main`. |
| `Scopes` | The variables visible at one point of a function. |

## Invariants

- Every `ExprKind::Path` and every `TypeExpr::Name` that isn't a built-in type has an entry in `names`. For
  `Point::new`, it says what `Point` is. The type checker looks up `new`, since members belong to types.
- `Resolution::Local` holds the `NodeId` of the pattern or parameter that defines the variable. A name in a pattern
  only has an entry if it isn't a new variable: for a struct without fields, for a constant, or if an alternative
  before this one already defines the variable.
- `functions(file)` lists functions in the order of their `FnId`s, and `adts(file)` does so for structs and enums.
  Lowering relies on both.
- `Resolution::Error` always means that an error has been reported. A function that is defined twice, or
  whose signature has a syntax error, resolves to it, so calls to it cause no further errors.

## Algorithms

1. **Collect all items**, so they can be used before they are defined. They share one set of names, since
   `Meters(1.0)` looks like a call and a constant looks like a variable. The functions of an `impl` block and the
   variants of an enum belong to their type and don't clash with others. `impl` works only for types of the program
   (E0211).
2. **Walk each body** with a stack of scopes. A `let` becomes visible after its own value, so
   `let x = x;` reads the earlier `x`. The variables of a pattern are visible in the condition and the value of its
   arm, or in the block after `if let` and `while let`.
   The parameters are only visible in the body. In the length of an array in the signature, a name means a constant,
   whatever the parameters are called. If there is none, but a parameter has the name, lowering reports that its value
   isn't known (E0310).
3. **Collect the variables of each pattern.** A pattern can define a name only once (E0201), except that
   alternatives must all define the same ones (E0321). A single name defines a variable, unless it is a constant or a
   struct without fields: `Red` doesn't mean `Light::Red`. A global variable can't be a pattern (E0310), since its
   value isn't known. If alternatives look like that, as in `Red | Green`, each name
   is E0320 instead. For a name on its own, the type checker reports this, because it knows which enum is matched.

`Scopes` keeps one hash map of visible names and a list of definitions, each with what the name meant
before. Leaving a scope undoes its definitions in reverse. A lookup is therefore one hash lookup, however
deep the nesting, and the whole stage takes time proportional to the file.

**Suggestions** compare the unknown name with every visible one by edit distance: the number of letters to add,
remove or replace, or of neighbours to swap. A name is suggested when at most a third of the longer one has to
change. A variant with exactly this name comes first, with its enum in front. Locals come before functions, and the
one defined first wins a tie. The type checker uses the same search for members. The work for this is limited: after
about 50 million compared letters in one file, further unknown names get no suggestion.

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
