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
  build/debug/viewer.pdb   what debuggers need, see the page on code generation
  build/run/debug/viewer.exe    what `crust run` starts, without a .pdb
  build/dev, build/release      the same for `--dev` and `--release`
```

`crust build`, `run` and `check` take the folder of a project, or a single `.crust` file, which is a program with one
module and no libraries. Without either, it is the project that the current folder is in.

## `crust.toml`

| Entry | Meaning |
|---|---|
| `name` | The name of the program or library, which follows the rules for names in Crust. |
| `libraries` | The folders of the libraries that can be used. |
| `link` | C libraries. One with a `/` or a `\` is a file, the others are found by the linker. |

All paths start at the folder of the `crust.toml` they are in, where it really is, even if a link led there. Mistakes
in it, and in how projects fit together, are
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
- Links to files and folders are followed. But every folder is a part of a project only once: a link to another
  folder in `src`, or a second link to the same one, is an error. Otherwise a few links could lead in a circle, or
  give more modules than any computer can hold.

All of these errors are E0209.

## Files

`manifest.rs` reads a `crust.toml`, `libraries.rs` follows the lists of libraries, and `project.rs` finds the modules.
At the end, `link.rs` starts the linker and explains its errors.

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
  is loaded once. Everything in a package is found from this real path.
- A build never leaves a broken program behind, and never replaces a file that it needs. If it fails, the last program
  that could be built is still there, with its `.pdb`. Several builds of the same project can run at once.
- If there is a mistake in a `crust.toml`, no module is read, since it isn't known what they can use.
- A file that can't be read, or isn't UTF-8, is in the tree with the text before the problem, so that the error has a
  place. It isn't parsed. What it defines isn't known, so nothing complains about names from it, and all other files
  are checked.
- What is in a module with a wrong name is checked as well.

## Algorithms

- **Libraries** are found depth first. The way to the current one is kept in a list, and a library that is already
  on it closes a circle, which the error shows step by step.
- **Modules:** `Search` walks through `src` once and drops folders without modules. It keeps the real paths of all
  folders so far, and reports one that comes up again. `Loader` then reads the files and builds the tree in the order
  of the names.
- **Linking** gets each C library once, in the order of the projects that list them. The linker gets its arguments
  in a file, because a command line has too little room for hundreds of libraries. It is started in an empty folder,
  since it also looks for libraries where it is started. It doesn't see the variables `LINK` and `_LINK_`, which
  could change the program.
- **Replacing** the program and its `.pdb` takes several steps, since no single one can change two files. `replace.rs`
  copies both beside their places, sets the old `.pdb` aside, and then renames the new `.pdb` and the new program. If
  the last step fails, because the program is still running, it takes the first ones back. A lock file lets builds of
  the same program do this one after another. Windows deletes that file even if the build is stopped. The other files
  have fixed names, so if a build was stopped in between, the next one finds them. If the new program is still waiting
  there, it takes the steps back, and otherwise it only removes the old `.pdb`.
- **`crust run`** leaves debug information out, because it takes long. Its programs have a folder of their own, so the
  one that `crust build` made can still be debugged. With `-o`, it only replaces the program. A `.pdb` that is there
  stays, and debuggers ignore it, because the new program doesn't name one.
- **Only a program replaces a program**, and only a `.pdb` a `.pdb`: `-o notes.txt` doesn't overwrite notes. An empty
  file can be replaced.
- **Temporary files** are in a folder of their own for each build, `crust-builds\PROCESS-NUMBER` in the temporary folder
  of the system. A lock file beside it says that the build is still running. If a build was stopped, the next one removes
  its folder.
- **Errors of the linker** are found by their numbers, because the text depends on the language of Visual Studio, and
  its letters on the code page of the system. If they are about a listed library, the error shows the line in the
  `crust.toml` (E0210). That is also so if the library needs a function from another one that isn't listed. If the
  program itself uses a C function that doesn't exist, the error shows the declaration (E0212). Everything else is
  printed as it is. In a language other than English, the name of the missing function is the first word in the line
  that is one of the declared functions.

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
