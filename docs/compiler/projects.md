# Projects (`crust_driver`)

## Purpose

Finds everything that belongs to a program: the libraries it uses, their files, and which module each file is. This
happens before anything is parsed.

```
viewer/
  crust.toml               name = "viewer"
                           libraries = ["../json"]
                           link = ["user32.lib", "extra/helper.lib"]
  src/main.crust           where the program starts, the module at the top
  src/shapes.crust         module `shapes`
  src/shapes/round.crust   module `shapes::round`
  build/debug/viewer.exe
```

`crust build`, `run` and `check` take the folder of a project, or a single `.crust` file, which is a program with one
module and no libraries. Without either, it is the project that the current folder is in.

## `crust.toml`

| Entry | Meaning |
|---|---|
| `name` | The name of the program or library, which follows the rules for names in Crust. |
| `libraries` | The folders of the libraries that can be used. |
| `link` | C libraries. One with a `/` or a `\` is a file, the others are found by the linker. |

All paths start at the folder of the `crust.toml` they are in. Mistakes in it, and in how projects fit together, are
E0210.

- **A project is a program or a library**, which has `src/lib.crust` instead of `src/main.crust`. A library can only
  be checked, because it is compiled together with each program that uses it. This lets LLVM optimize across all of
  them.
- **A library sees only what it lists itself.** What the program lists, or another library, doesn't count.
- **Names are unique** in the whole program, since they are the beginning of every path. A project also has no
  module and no item at its top with the name of a library that it lists.
- **Libraries can't use each other in a circle.** Modules in a project can.

## Modules

- Every `.crust` file below `src` is a module, and is checked, whether a `use` mentions it or not. Nothing declares
  modules, so a file can't be forgotten.
- A folder is a module too if there is a `.crust` file somewhere in it. `shapes.crust` and the folder `shapes` are the
  same module.
- Files with other endings, folders without modules, and names that start with a `.` are left alone.
- The name of a module must be a name in Crust. Upper and lower case count, also on Windows, where the file would be
  found either way: otherwise a program would stop working when somebody builds it on Linux.
- Links to files and folders are followed. One that leads back to a folder it is in would never end, so it is an
  error.

All of these errors are E0209.

## Files

`manifest.rs` reads a `crust.toml`, `libraries.rs` follows the lists of libraries, and `project.rs` finds the modules.

## Data structures

| Type | What it is |
|---|---|
| `Manifest` | What is in a `crust.toml`, with the place of every text. |
| `Package` | A program or library: where its folder is, how messages show it, and the libraries it lists. |
| `LinkedLibrary` | A C library: what the linker gets, and where it is listed. |
| `Entries` | What is in a folder, by name: a file, a folder with more `Entries`, or both. |
| `Project` | The result: the name of the program, where it is built, the tree of modules, the files to parse, and the C libraries. |

## Invariants

- The program is library 0. The other libraries follow in the order in which they are listed, each before those that
  it lists itself.
- Modules are in the order of their names, each before those below it, and so are the files. The order in which the
  system lists a folder never matters.
- Paths in messages are relative to the folder of the program: `src/shapes.crust`, or `../json/src/lib.crust`. They
  don't depend on the folder that `crust` was started in, and the panics of the finished program show them too.
  There is no relative path to another drive, so there it is `json/src/lib.crust`, with the name of the library.
- Libraries are told apart by the real paths of their folders, after links and `..`. One that is reached in two ways
  is loaded once.
- If there is a mistake in a `crust.toml`, no module is read, since it isn't known what they can use.
- A file that can't be read, or isn't UTF-8, is in the tree with the text before the problem, so that the error has a
  place. It isn't parsed. What it defines isn't known, so nothing complains about names from it, and all other files
  are checked.
- What is in a module with a wrong name is checked as well.

## Algorithms

- **Libraries** are found depth first. The way to the current one is kept in a list, and a library that is already
  on it closes a circle, which the error shows step by step.
- **Modules:** `find_modules` walks through `src` once and drops folders without modules. `Loader` then reads the
  files and builds the tree in the order of the names. The way to each folder keeps the real paths of all folders on
  it, and a folder whose real path contains one of them leads back.
- **Linking** gets each C library once, in the order of the projects that list them. The linker is started in the
  temporary folder with the object file, because it also looks for libraries where it is started. If it can't find
  one, the error shows the line in the `crust.toml`.

## Example

```
error[E0210]: these projects use each other in a circle
 --> ../text/crust.toml:2:14
  |
2 | libraries = ["../json"]
  |              ^^^^^^^^^ leads back to the first one
  |
 ::: ../json/crust.toml:2:14
  |
2 | libraries = ["../text"]
  |              --------- goes on here
  |
  = help: move what they share into another library
```
