# Syntax (`crust_syntax`)

## Purpose

Turns text into a syntax tree. The lexer splits the text into tokens, and the parser arranges them into a
tree that mirrors the source. Names and types mean nothing yet.

## Files

`lexer/` splits the text: `mod.rs` has the names and symbols, `numbers.rs` the numbers, and `text.rs` characters and
text. `parser/` builds the tree, with one file each for items, statements,
expressions, patterns, types, `use` lines and recovery.

## Data structures

| Type | What it is |
|---|---|
| `Token`, `TokenKind` | One word or symbol, where it is, and whether it starts a line. Text is stored without its escapes. |
| `PrimitiveType` | The built-in types. The lexer uses it to check number suffixes. |
| `ast::File` | The items of a file: functions, structs, enums, constants, global variables, `impl` and `extern` blocks, `use` lines, and `Error` where one couldn't be read. |
| `ast::UseItem`, `ast::UseTree` | A `use`, and what it brings in: one path, maybe with a new name, or several in braces that start with the same path. |
| `ast::GlobalItem` | A `const`, a `static` or a `static mut`, with its name, type and value. |
| `ast::Expr` | An expression with a `NodeId`, a kind and a span. |
| `ast::TypeExpr` | A type as it is written, such as `*const i32`, `[i32; 3]` or `(Point, bool)`. `*[T]` is one type, a slice, and not a pointer to something. |
| `ast::Pattern` | What a `let`, a `for`, an arm of a `match` or an `if let` compares a value with, and the variables it defines. |
| `ast::Arm` | One line of a `match`: a pattern, maybe an `if` with a condition, and an expression. |
| `ast::Path` | One or more names with `::` in between, as in `shapes::Point::new`. |
| `ast::Receiver` | The `self`, `*self` or `*const self` at the start of a method's parameters, and where its `restrict` is, if it has one. |
| `ast::Param` | A name and a type, and where the `restrict` before the name is, if there is one. |
| `NodeId` | A number for every expression, pattern and parameter, unique in its file. Name resolution uses it as a key. |

## Invariants

- Every file gives a complete tree, however broken it is. A part that couldn't be read is an `Error` node,
  and later stages stay quiet about those.
- The token list always ends in `Eof`, and the parser never moves past it.
- No tree is higher than `MAX_DEPTH` (2,000). Later stages can therefore walk it recursively, as long as
  they run inside `with_deep_stack`.
- After a `.`, the lexer reads digits as a name, so `t.0.1` is two fields and not the number `0.1`.
- A text or a character that isn't valid is reported once, and what follows it is read normally.
- A `'` starts a label if a name follows without a second `'` behind it, and either a `:` comes next, as in
  `'rows: loop`, or `break` or `continue` came before, as in `break 'rows`. In all other places it starts a character,
  so a forgotten quote is reported as one.
- A function whose parameters or return type have a syntax error is marked `signature_is_broken`, because
  its parameter list may be incomplete.
- `File::lost` has the names in all parts of a file that were skipped where items are expected. Name resolution and
  the type checker don't report that something with one of these names is missing.

## Algorithms

**Lexing** is one pass over the text. Every file is lexed with names of its own, which then get the numbers that
they have in the whole program, so files can be lexed and parsed on many threads. Keywords and symbols are matched
as whole strings, longest first. Words that later versions need, such as `trait`, are keywords already, so that
programs don't break then.

**Text** ends on the line where it starts, so that a forgotten quote doesn't turn the rest of the file into text. A
`\` at the end of a line goes on in the next one, without the spaces at its start. When the closing quote is
missing, the brackets and punctuation at the end of the line are read as code. Only if nothing there looks like
code, and the next quotes in the file are odd in number, was a text over several lines meant. Then all of it is
skipped.

| Literal | Type | |
|---|---|---|
| `'é'` | `char` | one character |
| `"a\n"` | `str` | UTF-8, without a zero byte at the end |
| `c"a"` | `*const u8` | for C: with a zero byte at the end, and none inside |

The escapes are `\n`, `\r`, `\t`, `\0`, `\\`, `\'`, `\"`, `\x41` up to `\x7f`, and `\u{1f600}`.

**Parsing** is recursive descent for items and statements, and precedence climbing for operators. It never
goes back over tokens it has read, so a correct file takes time proportional to its length.

**`restrict` in a wrong place**, such as `p: *restrict T` as in C, or in front of a variable, is reported once (E0106).
The rest is read as if it weren't there, so nothing else gets reported because of it.

**Depth.** `nested` counts how deep the recursion is, and `expr` counts how high the tree has become, which matters
where a loop builds it, as in `a + b + c`. Their sum is checked, so many long chains inside each other are caught
too. Types count in the same way. Statements next to each other don't add up. Past the limit, the rest of the
function body is skipped with a single E0105.

### Precedence

From tightest to loosest. Operators in one row group from left to right, except assignment.

| Operators | |
|---|---|
| `f()` `p[i]` `a.b` `a.b()` | |
| `-x` `!x` `&x` `*p` | |
| `as` | |
| `*` `/` `%` | |
| `+` `-` | |
| `<<` `>>` | |
| `&` | |
| `^` | |
| `\|` | |
| `==` `!=` `<` `<=` `>` `>=` | can't be chained |
| `&&` | |
| `\|\|` | |
| `..` `..=` | can't be chained; both stand in a `for`, and `..` also in `&a[1..3]`. For `..=` in patterns, see below. |
| `=` `+=` `-=` … | group from right to left |

### Loops

`loop`, `while`, `while let` and `for` can have a label in front: `'rows: loop { … }`. `break` can have a label and a
value, in this order, and `continue` a label. A `{` after `break` belongs to the value, except in a condition, as in
`while a && break { … }`: there it starts the body, like after every other expression.

`for pattern in values { … }` reads the values like a condition. So a struct needs parentheses, and in `0..{ … }` the
`{` starts the body. If another `{` follows the block on the same line, it was meant as the end of the range, and the
error says that it needs parentheses. A head with a `;` but without `in` is how C writes it, and gets an error of its
own.

### Patterns

| Pattern | Fits |
|---|---|
| `_` | every value |
| `name`, `mut name` | every value, which goes into a new variable |
| `7`, `-1`, `'a'`, `"text"`, `true` | this value |
| `1..=9`, `'a'..='z'` | the values from the first to the last |
| `&p` | a pointer to something that fits `p` |
| `(p, q)` | a tuple with fitting parts |
| `Point { x, y: p, .. }`, `Meters(p)` | a struct with fitting fields; `..` skips the others |
| `V::Null`, `V::Number(p)`, `V::Pair { a, .. }` | this variant of an enum, with fitting fields |
| `p \| q` | whatever fits `p` or `q` |

They are read in `match v { pattern if condition => value, … }`, `if let pattern = v { … }`, `while let`, `for` and
`let`. The comma after an arm can be left out if its value is a block. In a `let` without a value, there can only be a
name, since nothing is there yet to take apart.

### Struct literals in conditions

In `if a == P { … }` and `match a { … }`, the `{` could start a struct literal or a block. It always starts the block,
unless what follows can only be a field, as in `{ x: 1`. Then the literal is read as a whole, and a single error
asks for parentheses around it.

### Macros

`panic!("message")` is the only macro so far. The message is fixed text. Any other name before a `!` with brackets is
E0204, and everything in the brackets is skipped, since nobody knows what it means.

### Recovery

The goal is one error per mistake.

1. **Nothing is reported twice at the same token**, or at a token the lexer already reported. Values right
   after such a token on the same line belong to the same mistake, as in `$5` or `a § b`.
2. **A forgotten `;`** is reported just after the previous token, and parsing continues as if it were
   there. This applies when the next token starts a line or a statement.
3. **Brackets.** When something unexpected is inside brackets, the parser looks up the partner of the
   opening one. If it exists, parsing continues after it. If not, the opening bracket is reported as never
   closed, and parsing continues where it is. `}` is trusted more than `)`: it closes any `(` left open
   inside its block.
4. **A forgotten comma** between parameters or arguments doesn't lose the one after it.
5. **Anything else** skips to the next `;`, `}`, `fn`, `struct`, `enum`, `impl`, `pub` or `extern`, or to a `let` that
   starts a line, jumping over whole bracket pairs. A broken arm of a `match` ends where the next one starts.
6. **A block that ends in a broken statement** has an unknown value, so its type isn't reported as well.
7. **A `pub` with a mistake after it**, as in `pub(crate) fn f()`, still belongs to the item in the same line. Otherwise
   every module that uses the item would report that it is private.
8. **Habits from other languages**, such as `i++`, `&mut x` or a keyword used as a name, get a suggestion of their
   own.

The partners of all brackets are found in one pass, at the first error that needs them, so recovery is
linear too.

## Printer

`crust check --dump=ast` prints one item per line as nested lists. The value of a block is marked `tail`.

## Example

```crust
fn half(n: i32) -> i32 {
    let two = 2;
    n / two
}
```

```
(fn half ((n i32)) i32 (block (let two 2) (tail (/ n two))))
```
