# Gale language design

Status: draft 0.1, November 2026.

## Goals

Gale is a general-purpose, statically typed language for developers who know TypeScript. It aims to make native programs easy to read and write, with four design goals:

1. Use familiar TypeScript syntax where it helps readability without hiding mutation or runtime costs or compromising safety.
2. Aim for native performance comparable to Rust and C, with no garbage collector and no hidden runtime.
3. Safe code cannot have memory errors or data races, as in Rust.
4. A TypeScript developer can learn it faster than Rust or C.

Gale does not run TypeScript or JavaScript code, and it does not use npm packages. It looks like TypeScript, but it is a different language.

## The four core rules

### 1. Values, not shared pointers

Each variable owns its value. When you assign or pass a struct or an array, the receiver gets its own copy. Numbers in TypeScript already work this way. Gale applies the same rule to every type.

The compiler can move a value when the old variable is no longer needed. Arrays can share storage until one copy changes (copy-on-write). Copying a handle is different from copying the data it refers to: two copies of a channel still send to the same queue.

### 2. References only live inside a function call

An `inout` parameter lets a function change the caller's value. The caller writes `&x` for an explicit `inout` argument. For a method with `inout self`, the receiver must be writable but the call still looks like `point.scale(2)`.

A reference cannot go into a struct field, a variable or a return value. Because of this rule, Gale has no lifetime annotations like Rust's `'a`.

The compiler also rejects two `inout` uses of one value at the same time. This rule prevents data races and iterator invalidation (a change to a collection during a loop over it).

### 3. Shared structures use explicit tools

The value model does not fit trees with parent links, graphs or caches. For these, the standard library has two types:

| Type | How it works | Cost |
|---|---|---|
| `Pool<T>` with `Handle<T>` | An arena, that is, one store for many items of one type. A handle is an index plus a generation number. The pool compares the generation number on each access | One comparison per access |
| `Shared<T>` | Reference counting. A planned `Weak<T>` type will break cycles | One counter update per clone |

You pay these costs only in the code that uses these types.

### 4. No garbage collector and no hidden runtime

Generic functions compile to a separate copy for each type (monomorphization), so calls are direct. Structs have a C-like layout, and arrays of structs are contiguous. At the end of its owner's scope, the compiler frees the value.

## Syntax summary

Each feature has a full program in [examples/](examples/).

| Feature | Example file |
|---|---|
| Variables, template strings | [01_hello.gl](examples/01_hello.gl) |
| Number types | [02_numbers.gl](examples/02_numbers.gl) |
| Structs and methods | [03_types.gl](examples/03_types.gl) |
| Interfaces and generics | [04_interfaces.gl](examples/04_interfaces.gl) |
| Tagged unions and `match` | [05_unions.gl](examples/05_unions.gl) |
| Null safety | [06_null.gl](examples/06_null.gl) |
| Value semantics and `inout` | [07_values.gl](examples/07_values.gl) |
| Errors with `throws` and `try` | [08_errors.gl](examples/08_errors.gl) |
| `Pool<T>` and handles | [09_pool.gl](examples/09_pool.gl) |
| Tasks and channels | [10_tasks.gl](examples/10_tasks.gl) |
| `unsafe` and C functions | [11_unsafe.gl](examples/11_unsafe.gl) |

### Numbers

`int` is a 64-bit signed integer and `float` is a 64-bit float. Sized types exist for layout and speed: `i8` to `i64`, `u8` to `u64`, `isize`, `usize`, `f32`. The names `i64` and `f64` also denote `int` and `float`.

The compiler never converts between number types on its own. You write `int(x)` or `float(x)`. A literal takes the type that the code expects, so `const c: u8 = 255` and `let p: Point = { x: 3, y: 4 }` are valid.

### Types and methods

`type` declares data. `impl` adds methods. A method takes `self` for read access or `inout self` to change the value.

```ts
type Point = { x: float, y: float }

impl Point {
  function scale(inout self, k: float): void {
    self.x *= k
    self.y *= k
  }
}
```

A standalone `scale(&point, 2)` could do the same work. Use `impl` to give several types a common operation without putting type names into function names. Each type supplies its own `scale`, and a generic caller can require that method. No class hierarchy or extra field is needed.

A function without `self` in an `impl` is called on the type, for example `Point.origin()`. The special name `constructor` supports `new Point(x, y)`. Both return ordinary values. See [constructors and associated functions](handbook.md#constructors-and-associated-functions).

### Interfaces

Interfaces are structural, as in TypeScript. If a type has the required methods, it matches the interface. There is no `implements` keyword. A generic parameter names its interface with `<T: Shape>`.

In [the area example](examples/04_interfaces.gl), `total` accepts either a batch of circles or a batch of squares. Each call uses one concrete element type. To mix known cases in one array, use a union and `match`.

### Unions and match

A union of object types with a shared string field (`kind` in the examples) is a tagged union. A `match` must cover every case. In a `match` arm, `{` after `=>` starts a block. To return an object literal from an arm, wrap it in `( )`.

### Null

`T | null` means "a `T` or nothing". A check like `if (x != null)` narrows `x` inside the branch. `x?.field` skips a lookup when `x` is absent, and `x ?? fallback` supplies a value for that expression. Neither changes the original variable. There is no `undefined`.

### Errors

A function lists its errors after `throws`. A caller either handles the error with `catch (expr) { ... }` or passes it on with `try`. A signature can list more than one error type, as in `throws IoError | ParseError`. The caller can match each case separately. A panic is not a declared error and cannot be caught this way.

### Concurrency

`spawn` starts a task. The task gets copies of the values that it uses, so two tasks never hold `inout` access to the same value. Data that tasks change together must sit in a `Mutex`, usually inside a `Shared`. The words `async` and `await` are reserved. The plan is to compile them to state machines that need no runtime.

### Unsafe code

An `extern "C"` block declares functions that use the C calling convention, regardless of implementation language. See [external calls and intrinsics](../interop/). Raw pointers (`*T`) and calls to C functions are only allowed inside `unsafe { }` blocks. Inside such a block, the compiler does not protect memory. A future package registry will show which packages contain `unsafe` code.

## Statement endings

Semicolons are optional. The parser uses three rules:

1. A statement ends at `;`, at a line break, or before `}`.
2. A `(` or `[` at the start of a line starts a new statement. It never continues the line above. This rule removes the main trap of JavaScript's automatic semicolons.
3. `return` with nothing after it on the same line returns no value.

A line that starts with `.` or with a binary operator continues the line above, so method chains can span lines. Two statements on one line need a `;` between them.

`i++` and `i--` are statements. They do not produce a value, so `a[i++]` is not valid.

## What Gale removes from TypeScript

If code uses one of these TypeScript features, the compiler explains the replacement. The parser or the type checker reports each one.

| TypeScript | Gale replacement | Why |
|---|---|---|
| `===` and `!==` | `==` and `!=` | Gale `==` never converts types |
| `var` | `let` or `const` | One scoping rule |
| `undefined` | `null` | One way to say "missing" |
| `any`, `unknown` | Unions or generics | Every value has a known layout |
| `class` | `type` plus `impl` | No inheritance, no hidden pointers |
| `enum` | String unions or tagged unions | One feature instead of two |
| Top-level `let` | `const`, or values passed from `main` | No global mutable state |
| Fields that hold references | Owned values, indexes, `Handle<T>` | No lifetimes |
| Untyped exceptions | `throws` and `try` | Errors are visible in signatures |
| `number` | `int`, `float` and sized types | Integer and float math differ in speed and meaning |

## Compiler architecture

The compiler is written in Rust. LLVM is the default backend. Gust, Gale’s own backend, generates ARM64 assembly for Apple silicon macOS. Both produce native executables. See the [roadmap](../ROADMAP.md).

```
source (.gl)
  -> lexer        tokens                                   syntax
  -> parser       syntax tree                              syntax
  -> resolve      files, imports, declarations             check
  -> check        types, null narrowing, match coverage,   check
                  throws, inout exclusivity
  -> typed tree   every expression typed, every            check (typed.rs)
                  conversion explicit
  -> back end     native: MIR, optimizer, AArch64          native
                  assembly, then an object file
                  or llvm: LLVM IR, then an object file    llvm
                  Each makes one copy per generic type.
  -> link         object and matching Gale runtime         system linker
```

All stages work. Both back ends read the same typed tree.

Gust can use Gale-specific ownership information directly. For example, a string with one owner can grow in place. The goal is to outperform LLVM on every benchmark, not just the median.

### Memory at run time

Strings, arrays and closures live on the heap with a reference count. A copy adds one to the count. When the count reaches zero, the runtime frees the memory. If another owner shares an array, a change first gives the array its own buffer (copy-on-write). Reference cycles cannot form, because values cannot hold references. Values hold only owned values, indexes and handles.

The compiler builds `runtime/*.gl` into a target-specific archive and embeds it for reference counting, arrays, strings, printing, files and threads. The built-in modules in `std/` expose these capabilities in Gale. `extern "C"` specifies a calling convention, not the language implementing a function. `interop/c/gale.h` remains available for optional interop. See [standard library architecture](stdlib-architecture.md).

### Checks at run time

These errors stop the program with exit code 101 and a source location:

- An array index out of range
- Integer overflow and division by zero
- A number conversion that does not fit, such as `u8(300)`
- A `Pool` handle to a removed item
- `panic(...)` and a failed `assert(...)`

After the language can compile real programs, the plan is to rewrite the compiler in Gale. This step is called self-hosting.

## Decisions

| Decision | Choice | Status |
|---|---|---|
| Compiler language | Rust | Decided |
| Back end | LLVM 23 by default in standard builds; Gust is an alternative on Apple silicon macOS | Decided |
| Memory | Reference counting with copy-on-write. No garbage collector | Decided |
| Integer overflow | Stops the program in every build | Default, open to change |
| Modules | One file is one module. `import { a } from "./file"` reads `file.gl` from the folder of the file with the import | Default |
| Packages | `gale.toml` describes a binary or source library. `pkg/name` selects a declared local path dependency. No registry or implicit hooks | Default |
| Constructors | `new T(args)` calls `function constructor(args): T` in an `impl T` block | Default |
| Interfaces | Only as bounds of generic parameters. A union holds values of mixed types | Default |
| `class` keyword | Not included. The parser explains `type` plus `impl`. | Default, open to change |
| Default number type | `int` and `float`, no `number` | Default, open to change |
| Equality | `==` only, never converts types. It compares strings, arrays and structs by value | Default |
| Semicolons | Optional, with the rules above | Default |

## Open questions

1. In a `match` arm, the last expression of a block is its value. Does this rule stay, or does the value need an explicit keyword?
2. Are local source packages enough, or do real consumers need remote distribution and lockfiles?
3. Does Gale include a `defer` statement for cleanup, or only destructors?
4. Do interfaces also work as types for values of mixed types, with dynamic dispatch?
5. `async` and `await` are reserved but not built. Do tasks and channels cover enough?
