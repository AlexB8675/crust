# Projects (`crust_driver`)

## Purpose

Finds the files of a program, and which module each of them is. This happens in `project.rs`, before anything is
parsed.

```
viewer/
  src/main.crust           where the program starts, the module at the top
  src/shapes.crust         module `shapes`
  src/shapes/round.crust   module `shapes::round`
  build/debug/viewer.exe
```

`crust build`, `run` and `check` take the folder of a project, or a single `.crust` file, which is a program with one
module.

## Rules

- Every `.crust` file below `src` is a module, and is checked, whether a `use` mentions it or not. Nothing declares
  modules, so a file can't be forgotten.
- A folder is a module too if there is a `.crust` file somewhere in it. `shapes.crust` and the folder `shapes` are the
  same module.
- Files with other endings, folders without modules, and names that start with a `.` are left alone.
- The name of a module must be a name in Crust. Upper and lower case count, also on Windows, where the file would be
  found either way: otherwise a program would stop working when somebody builds it on Linux.
- Links to files and folders are followed. One that leads back to a folder it is in would never end, so it is an
  error.

All of these errors have the code E0209.

## Data structures

| Type | What it is |
|---|---|
| `Project` | The folder of the program, its name, where it is built, the tree of modules, and the files to parse. |
| `Entries` | What is in a folder, by name: a file, a folder with more `Entries`, or both. |
| `ModuleTree` | From `crust_resolve`: the modules with their names, parents and files. |

## Invariants

- Modules are in the order of their names, each before those below it, and so are the files. The order in which the
  system lists a folder never matters.
- Paths are relative to the folder of the project. Errors show `src/shapes.crust`, wherever the project lies and
  whatever folder `crust` was started in, and so do the panics of the finished program.
- A file that can't be read, or isn't UTF-8, is in the tree with the text before the problem, so that the error has a
  place. It isn't parsed. What it defines isn't known, so nothing complains about names from it, and all other files
  are checked.
- What is in a module with a wrong name is checked as well.

## Algorithm

`find_modules` walks through `src` once and drops folders without modules. `Loader` then reads the files and builds
the tree in the order of the names. The way to each folder keeps the real paths of all folders on it, and a folder
whose real path contains one of them leads back.

## Example

With the files above and a file `src/2d.crust`:

```
error[E0209]: `2d` can't be the name of a module
 --> src/2d.crust
  |
  = help: names use the letters a to z, digits and `_`, and don't start with a digit
```
