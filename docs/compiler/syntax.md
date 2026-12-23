# Syntax (`crust_syntax`)

## Purpose

Turns text into a syntax tree. The lexer splits the text into tokens, and the parser arranges them into a
tree that mirrors the source. Names and types mean nothing yet.

## Data structures

| Type | What it is |
|---|---|
| `Token`, `TokenKind` | One word or symbol, where it is, and whether it starts a line. |
| `PrimitiveType` | The built-in types. The lexer uses it to check number suffixes. |
| `ast::File` | The items of a file: functions, structs, `impl` and `extern` blocks, and `Error` where one couldn't be read. |
| `ast::Expr` | An expression with a `NodeId`, a kind and a span. |
| `ast::TypeExpr` | A type as it is written, such as `*const i32` or `(Point, bool)`. |
| `ast::Path` | A name, with the type in front if there is one, as in `Point::new`. |
| `ast::Receiver` | The `self`, `*self` or `*const self` at the start of a method's parameters. |
| `NodeId` | A number for every expression, `let` and parameter, unique in its file. Name resolution uses it as a key. |

## Invariants

- Every file gives a complete tree, however broken it is. A part that couldn't be read is an `Error` node,
  and later stages stay quiet about those.
- The token list always ends in `Eof`, and the parser never moves past it.
- No tree is higher than `MAX_DEPTH` (2,000). Later stages can therefore walk it recursively, as long as
  they run inside `with_deep_stack`.
- After a `.`, the lexer reads digits as a name, so `t.0.1` is two fields and not the number `0.1`.
- A function whose parameters or return type have a syntax error is marked `signature_is_broken`, because
  its parameter list may be incomplete.

## Algorithms

**Lexing** is one pass over the text. Keywords and symbols are matched as whole strings, longest first.
Words that later versions need, such as `trait`, are keywords already, so that programs don't break then.

**Parsing** is recursive descent for items and statements, and precedence climbing for operators. It never
goes back over tokens it has read, so a correct file takes time proportional to its length.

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
| `=` `+=` `-=` … | group from right to left |

### Struct literals in conditions

In `if a == P { … }`, the `{` could start a struct literal or the block of the `if`. It always starts the block,
unless what follows can only be a field, as in `{ x: 1`. Then the literal is read as a whole, and a single error
asks for parentheses around it.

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
5. **Anything else** skips to the next `;`, `}`, `fn`, `struct`, `impl`, `pub` or `extern`, or to a `let` that
   starts a line, jumping over whole bracket pairs.
6. **A block that ends in a broken statement** has an unknown value, so its type isn't reported as well.
7. **Habits from other languages**, such as `i++`, `&mut x` or a keyword used as a name, get a suggestion of their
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
