# Name resolution (`crust_resolve`)

## Purpose

Finds out what every name refers to: a variable, a parameter, a function, a struct, an enum, a constant or a global
variable. It follows `use` lines, checks that every type exists, and that nothing private is used. The syntax trees
stay as they are; the answers go into tables, one for each module.

## Files

`modules.rs` has the tree of modules, and `visibility.rs` says what can be used where. `adt_names.rs` knows how code
in a module can write a type of another one. `items.rs` collects what each module defines, `imports.rs` follows the
`use` lines, and `names.rs` finds what a path means. `bodies.rs` walks through functions, with the help of
`patterns.rs` and `scopes.rs`. `suggest.rs` finds the name that was probably meant.

## Rules

- **Types, functions, constants and global variables of a module share one set of names**, together with what its
  `use` lines bring in. The modules below it belong to the set too, but can only be reached with `use`. Each name
  can be there once (E0201).
- **A `use` starts at the top of the project**, in every file. The first name is a module there, a library, or an item
  of `main.crust`. This way a line means the same everywhere and survives when it moves to another file.
- **A path in code starts with a name of its own module.** `round::area` needs a `use shapes::round;`, so the top of a
  file shows everything that it depends on.
- **Private** things can be used in the module that defines them and in all modules below that (E0207). This goes for
  items, fields, and functions of types, which belong to the module with their `impl` block. Variants and their fields
  are as visible as the enum. Modules are never private.
- **`pub use`** passes a name on to other modules. It has to be `pub` itself.
- **A library** is named like the project that it is, and `use` finds it beside the modules at the top. So that a
  name never means two things there, no module and no item at the top can have the name of a library that is listed
  (E0210).
- **`impl`** works for every type of the same project, in any of its modules (E0211).

## Data structures

| Type | What it is |
|---|---|
| `ModuleTree` | All modules and libraries. A module has a name, a parent, and a file, unless it is only a folder. |
| `FnId` | A function, numbered module by module, in source order. Those in `extern` and `impl` blocks count too. |
| `AdtId` | A struct or an enum, numbered in the same way. The name stands for "algebraic data type". |
| `ConstId`, `StaticId` | A constant or a global variable, each numbered in the same way. |
| `Resolution` | What a name refers to: `Local`, `Fn`, `Adt`, `Variant`, `Member`, `Const`, `Static`, or `Error` when that has already been reported. |
| `Resolutions` | All items by their numbers, the answers for each module, and `main`. |
| `Definitions` | What every module defines and brings in. Nothing changes in it while bodies are resolved, so each module can be resolved on its own. |
| `AdtNames`, `AdtName` | The names that structs and enums have in each module, and which `use` line is missing if a module has none for a type. Help must not lead to the next error. |
| `Lost` | From the parser: the names in the parts of a file that couldn't be read. |
| `Findings` | The errors in one module or function. The help of some is still missing, because it takes a search for similar names. |
| `Step` | One name in a `use` line, and where it leads once that is known. |
| `Scopes` | The variables visible at one point of a function. |

## Invariants

- Every `ExprKind::Path` and every `TypeExpr::Name` that isn't a built-in type has an entry in `names` of its module.
  For `Point::new`, it is `Member` with the type. The type checker looks up `new`.
- `Resolution::Local` holds the `NodeId` of the pattern or parameter that defines the variable. A name in a pattern
  only has an entry if it isn't a new variable: for a struct without fields, for a constant, or if an alternative
  before this one already defines the variable.
- `functions(file)` lists functions in the order of their `FnId`s, and `adts(file)` does so for structs and enums.
  Lowering relies on both.
- `Resolutions::main` is what `main` means in the module at the top of the program, whether that module defines it or
  brings it in with `use`.
- `Resolution::Error` always means that an error has been reported. A function that is defined twice, or
  whose signature has a syntax error, resolves to it, so calls to it cause no further errors.

## Algorithms

1. **Collect all items** of all modules, so they can be used before they are defined. They share one set of names,
   since `Meters(1.0)` looks like a call and a constant looks like a variable. The functions of an `impl` block and
   the variants of an enum belong to their type and don't clash with others.
2. **Follow every `use`.** Each name in it is a step that starts where the one before it ends, and a step that finds
   another `use` waits for that. Every step is followed once and remembers where it led, so this takes time
   proportional to the names in all `use` lines. A step that waits for itself is in a circle (E0208). The steps that
   wait are in a list, not in recursive calls, so a chain can have any length. A `use` that fails defines its name
   as `Resolution::Error`, so one mistake gives one error. If there is also a module with this name, a path can still
   start there, since the `use` was probably meant for it. If a name isn't found, but may be in a part of the file
   that couldn't be read (`Lost`), nothing is reported either: the syntax error is the mistake.
3. **Walk each body** with a stack of scopes. A `let` becomes visible after its own value, so
   `let x = x;` reads the earlier `x`. The variables of a pattern are visible in the condition and the value of its
   arm, or in the block after `if let`, `while let` and `for`. What a `for` goes through can't use them.
   The parameters are only visible in the body. In the length of an array in the signature, a name means a constant,
   whatever the parameters are called. If there is none, but a parameter has the name, lowering reports that its value
   isn't known (E0310).
4. **Collect the variables of each pattern.** A pattern can define a name only once (E0201), except that
   alternatives must all define the same ones (E0321). A single name defines a variable, unless it is a constant or a
   struct without fields: `Red` doesn't mean `Light::Red`. A global variable can't be a pattern (E0310), since its
   value isn't known. If alternatives look like that, as in `Red | Green`, each name
   is E0320 instead. For a name on its own, the type checker reports this, because it knows which enum is matched.

`Scopes` keeps one hash map of visible names and a list of definitions, each with what the name meant
before. Leaving a scope undoes its definitions in reverse. A lookup is therefore one hash lookup, however
deep the nesting, and the whole stage takes time proportional to the files.

**Suggestions** compare the unknown name with every visible one by edit distance: the number of letters to add,
remove or replace, or of neighbours to swap. A name is suggested when at most a third of the longer one has to
change. A variant with exactly this name comes first, with its enum in front. Locals come before functions, and the
one defined first wins a tie, and of several modules the nearest one. Names that are private where the unknown one
is written are never suggested. If another module has a `pub` item with exactly this name, the help is the `use`
line to add. The type checker uses the same search for members.

The work for this is limited: after about 50 million compared letters in one stage, further unknown names get no
suggestion. Modules and functions are checked side by side, so they don't search themselves, or it would depend on
the threads which one still can. Each returns its `Findings`: errors, some of them with a note what to search. The
searches follow for one part after the other, in the order of the source, which is also the order in which errors
are printed. For this, a name keeps a copy of the variables around it, of the last 1,000 at most.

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
