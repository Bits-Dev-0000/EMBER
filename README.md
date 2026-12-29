# Ember

Ember is a small, statically typed programming language with **mutable value
semantics (MVS)**. It looks like a compact Rust-flavoured script, checks types
and value usage before running, and compiles to a native executable through a
Rust backend.

```ember
fn greet(name: String) -> String {
    return "Hello, " + name
}

fn main() {
    let user = "Developer"
    print(greet(user))
}
```

```console
$ emberc run examples/hello/main.emb
Hello, Developer
```

## Highlights

- **Five primitive types**: `Int` (64-bit signed), `Float` (64-bit IEEE),
  `Bool`, `String`, and `Unit`.
- **Static type inference** for locals; parameter and return types are written
  down, and recursion / forward references work because all signatures are
  collected before bodies are checked.
- **Mutable value semantics**: values behave like independent copies, but
  `String` is not `Copy`. Consuming a `String` moves it; using it again is a
  compile-time error. `print` and comparisons borrow instead.
- **Native output**: the compiler emits standalone Rust and invokes `rustc`
  to produce an executable. The runtime is embedded in the generated file, so
  no Ember runtime library is needed at run time.
- **No external crates**: the workspace builds offline with only the Rust
  standard library.
- **No semicolons required**: statements end at a newline or `;`.

## Language at a glance

```ember
fn fib(n: Int) -> Int {
    if n < 2 {
        return n
    }
    return fib(n - 1) + fib(n - 2)
}

fn exclaim(text: String, times: Int) -> String {
    var result = text
    var i = 0
    while i < times {
        result = result + "!"
        i = i + 1
    }
    return result
}

fn main() {
    let greeting = "Hello, Ember"
    print(greeting)
    print(exclaim(greeting, 1))
    print(fib(10))
}
```

| Feature | Syntax |
| --- | --- |
| Functions | `fn name(a: Int) -> Int { ... }` (`->` omitted or `Unit` means no value) |
| Bindings | `let x = 1` (immutable), `var x = 1` (mutable), optional `: Type` |
| Assignment | `x = x + 1` (only `var` targets) |
| Control flow | `if cond { ... } else if ... { ... } else { ... }`, `while cond { ... }` |
| Returns | `return expr`, bare `return`, `return` with nothing for `Unit` |
| Built-in | `print(value)` for every non-`Unit` type |
| Operators | `+ - * / %`, `== != < <= > >=`, `&& \|\| !`, unary `-` |
| Comments | `// line` and `/* block */` |

Full details live in [`docs/`](docs/):

- [`docs/LANGUAGE.md`](docs/LANGUAGE.md) — concepts, values, errors, limitations
- [`docs/SYNTAX.md`](docs/SYNTAX.md) — lexical rules, grammar, precedence
- [`docs/TYPE_SYSTEM.md`](docs/TYPE_SYSTEM.md) — types, inference, operator rules
- [`docs/MEMORY_MODEL.md`](docs/MEMORY_MODEL.md) — moves, borrows, loops
- [`docs/CONCURRENCY.md`](docs/CONCURRENCY.md) — status and planned design
- [`docs/COMPILER.md`](docs/COMPILER.md) — pipeline, crates, CLI, testing

## Compiler pipeline

```
source (.emb)
  → ember-lexer      tokens
  → ember-parser     surface AST (ember-ast)
  → ember-typeck     typed IR (ember-ast::typed)
  → ember-ownership  flow-sensitive move checking
  → ember-codegen    Rust source (embeds ember-runtime::print)
  → rustc            native executable
```

The `emberc` driver in `crates/ember-compiler` runs the whole pipeline.
Semantic phases stop before code generation: a program with a type or
ownership error never reaches `rustc`.

## Building

Prerequisites: a Rust toolchain (`cargo` and `rustc`, edition 2021) available
on `PATH`. The compiler invokes `rustc` at run time to build Ember programs.

```console
$ cargo build --workspace
$ cargo test --workspace
```

To build an optimized compiler binary:

```console
$ cargo build --release -p ember-compiler
$ ./target/release/emberc --help
```

If `rustc` is not on `PATH`, set `EMBER_RUSTC` to the full path of the
`rustc` executable. Otherwise `emberc` checks `PATH`, then `~/.cargo/bin`.

## Using `emberc`

```console
$ emberc build <file.emb> [-o <output>]   # compile to a native executable
$ emberc run <file.emb>                   # compile, run, and clean up
$ emberc check <file.emb>                 # parse, type-check, ownership-check
$ emberc emit-rust <file.emb>             # print the generated Rust source
```

- `build` writes `<file>.exe` on Windows and `<file>` (extension removed) on
  Unix unless `-o`/`--output` is given.
- `run` compiles into the system temporary directory, runs the program, and
  deletes the temporary executable afterwards. The program's exit code is
  returned.
- `check` prints nothing and exits `0` on success.
- Exit codes: `0` success, `1` program/compiler error, `2` command-line usage
  error.

Error messages include the phase and source location:

```text
error[ownership]: use of moved value `user`
  --> line 7, column 13
```

## Examples

| Example | What it shows | Expected output |
| --- | --- | --- |
| `examples/hello/main.emb` | functions, `String` concatenation, `print` | `Hello, Developer` |
| `examples/basics/main.emb` | recursion, `if`, `while`, `var`, string building, moves | six lines, ending in `fib works` |

```console
$ emberc run examples/hello/main.emb
$ emberc run examples/basics/main.emb
```

## Repository layout

```
Cargo.toml, Cargo.lock     workspace manifest and lockfile
crates/
  ember-ast/               spans, diagnostics, surface AST, typed IR
  ember-lexer/             tokenizer
  ember-parser/            recursive-descent parser
  ember-typeck/            signature collection, inference, type checking
  ember-ownership/         move/borrow analysis (MVS)
  ember-codegen/           typed IR → Rust source
  ember-runtime/           print runtime (embedded into generated Rust)
  ember-compiler/          library driver + emberc CLI + end-to-end tests
examples/hello/main.emb
examples/basics/main.emb
docs/                      language and compiler documentation
```

Each compiler crate has unit tests next to its implementation. End-to-end
tests live in `crates/ember-compiler/tests/e2e.rs`; they compile and run the
examples, check the move error path, and verify CLI exit codes. (There is no
separate top-level `tests/` directory.)

## Status and limitations

Ember is a v0 language and implementation. The following are intentionally
not implemented yet:

- **Concurrency**: no threads, channels, or `spawn`; see
  [`docs/CONCURRENCY.md`](docs/CONCURRENCY.md).
- **Composite types**: no structs, enums, tuples, arrays, or maps; only the
  five primitive types.
- **User-defined generics, traits, or operator overloading**: the only
  generic surface is the built-in `print` runtime function.
- **Closures, nested functions, or first-class functions**.
- **Modules/imports**: a program is a single `.emb` file.
- **Explicit borrow/lifetime syntax**: none. Ownership is inferred by the
  flow-sensitive pass; there are no `&`, `ref`, or lifetime annotations.
  Shadowing (`let x = 1` then `let x = "text"`) is allowed.
- **`Int` minimum literal**: `9223372036854775808` is rejected by the lexer,
  so `-9223372036854775808` cannot be written as a literal; use
  `-9223372036854775807 - 1`.
- **External crates or LLVM backend**: generated code is compiled by `rustc`.
- **Floats** do not support `%`, and `Float`/`String` values cannot be used
  where an `Int` is required.

## License

Licensed under the Apache License, Version 2.0. See [`LICENSE`](LICENSE).
