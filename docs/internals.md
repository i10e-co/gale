# Gale compiler internals

This guide is for people who change the compiler. It explains how a `.gl` file becomes an executable, where each part of the work happens, and how to add a feature.

For the language itself, see the [handbook](handbook.md). For the design decisions, see [design.md](design.md).

## 1. The pipeline

```
source (.gl)
  │  syntax    lexer.rs, parser.rs
  ▼
syntax tree (ast.rs)
  │  check     resolve.rs: files, imports, declarations, signatures
  │            bodies.rs:  function bodies
  ▼
typed program (program.rs + typed.rs)
  │
  ├─ native   lower.rs ─► MIR ─► opt/ ─► arm64.rs ─► assembly (.s)
  │                                          as assembles it ─► object file
  │
  └─ llvm     generator.rs, functions.rs ─► LLVM module ─► object file
  ▼
system linker + embedded Gale runtime archive ──► executable
```

Each stage reads only the output of the stage before it. Code generation never looks at the syntax tree. The checker never calls a back end. A back end is the part that turns the typed program into machine code. `glc` selects one with `--backend`. LLVM is the default. Gust (`--backend gust`, alias `native`) targets Apple silicon macOS. See [external calls and intrinsics](../interop/).

### The repository

The top-level folders hold different kinds of things:

| Folder | What it holds |
|---|---|
| `std/` | The standard library, in Gale. `"std/io"` groups `io.gl`, `fs.gl` and `path.gl` |
| `runtime/` | Gale runtime and platform bindings |
| `interop/` | External calls, intrinsic declarations and the C adapter header |
| `tools/` | The Gale projects `glc` and `gale-lsp` |
| `toolchain/` | Compiler crates, compiler queries and build-time packaging |
| `editors/` | The editor extensions, and the Tree-sitter grammar that some of them use |
| `tests/` | Gale programs that are tests, in one folder for each kind of result |
| `docs/` | The handbook, the references, and the example programs |

### The crates

Each crate in `toolchain/` has the name of the step that it does:

| Crate | What it does | Depends on |
|---|---|---|
| `syntax` | Text to syntax tree: tokens, lexer, parser, and the `Diagnostic` type | nothing |
| `check` | Manifests, dependency resolution, names, imports, types and the safety rules | `syntax`, `serde`, `toml`, `semver` |
| `native` | Typed program to executable: the compiler's optimizer and AArch64 code generator | `check` |
| `llvm` | Typed program to executable through LLVM, enabled by default | `check`, `inkwell` |
| `glc` | Source compilation and runtime bootstrap | `syntax`, `check`, `native`, `tempfile`, `llvm` by default |
| `language-server` | `gale-query` and build-time packaging for the Gale server | `syntax`, `check`, `serde`, `serde_json`, `glc` (build only) |

The server does not load a code generator. It calls compiler queries for errors, completion, hover, definitions and the outline.

## 2. Syntax: `syntax`

### Tokens and the lexer

`lexer.rs` turns text into a list of `Token`s. Each token has a kind, a byte span, and the flag `newline_before`. The parser uses that flag for the rules that end statements.

A template string becomes one `Template` token. Its parts are text and the spans of the `${ }` expressions. The parser later reads each expression span with `lex_at`, which keeps the byte offsets of the original file.

`from` and `of` are not keywords. They are identifiers that the parser recognizes in one place each.

### The parser

`parser.rs` is a recursive-descent parser. Binary operators use precedence climbing (an algorithm that orders operators by priority) in `parse_binary`.

These functions hold the statement rules:

- `stmt_ends_here` and `end_stmt` decide where a statement ends.
- In `parse_postfix`, a call `(` or an index `[` on a new line does not continue the expression. A `.` always continues.
- `Return` with `stmt_ends_here` true has no value.

On an error, the parser records a `Diagnostic` and skips to the next line that starts with an item keyword, in `recover_to_item`. One mistake gives one message, and later functions still parse.

TypeScript habits get their own errors in the parser: `===`, `var`, `class`, `enum`, `undefined`, `any`, top-level `let`, and `&` in types. Each message names the Gale replacement.

### The syntax tree

`ast.rs` records only what the program says. Names are plain strings. Types are `TypeExpr` values, not types. Every node has a `Span` for error messages.

## 3. The program model: `program.rs` and `types.rs`

The checker fills one `Program` value. It holds tables, and every declaration has an index into its table:

| Table | Index type | Holds |
|---|---|---|
| `files` | `FileId` | The path, the text and the syntax tree of each file |
| `types` | `TypeId` | Each `type` declaration and each built-in opaque type |
| `generics` | `GenericId` | Each type parameter, with its bounds |
| `ifaces` | `IfaceId` | Each interface and its method signatures |
| `fns` | `FnId` | Each function and method, with its signature and its body in typed form |
| `impls` | `ImplId` | Each `impl` block: its type parameters, its target type, its methods |
| `consts` | `ConstId` | Each top-level `const` and its value in typed form |
| `lambdas` | `LambdaId` | Each lambda, its body and its captured values |

### Types

`types.rs` defines `Ty`. Equal `Ty` values are the same type, and different `Ty` values are different types. These rules keep that true:

- A declared struct or union is `Ty::Adt(id, args)`. It is nominal: two declarations with the same fields are different types.
- An object type without a name is `Ty::Object`. Its fields are sorted by name, so `{ a, b }` and `{ b, a }` are one type.
- A union without a name is `Ty::Union`. `Program::union_of` builds it. It flattens nested unions, removes duplicates and sorts the variants, with `null` last.
- A type parameter is `Ty::Param(id)`. `Ty::subst` replaces parameters with concrete types.
- `Ty::Lit("circle")` is a string literal type. It holds no data at run time.
- `Ty::Never` is the type of `panic(...)` and of a block that always returns. It converts to every type.
- `Ty::Error` marks an expression that already has an error. It matches every type, so one mistake gives one message.

A `type` declaration becomes one of four kinds in `TypeDefKind`:

| Right side | Kind | Example |
|---|---|---|
| An object type | `Struct`, fields in declaration order | `type Point = { x: float }` |
| A union | `Union`, variants flattened | `type Color = "red" \| "green"` |
| Anything else | `Alias`, replaced by its target | `type Grid = int[][]` |
| Declared in `extern "intrinsic"` | `Opaque` | `type Channel<T>` |

Only an alias is replaced by its target. A struct or a union keeps its name, so it can refer to itself through an array, as in `Json[]`.

### Questions about types

`Program` answers the questions that the checker and code generation both ask:

- `fields(ty)` gives the fields of a struct or object type, with the type arguments applied.
- `variants(ty)` gives the variants of a union. `leaf_types(ty)` gives the variants, or the type itself.
- `lookup_methods(ty, name)` finds the methods that apply to a type. For each `impl`, it calls `unify` on the `impl` target and the type. It also makes sure that the `impl` parameters meet their bounds. So `impl<T: Ord> T[]` applies to `int[]` but not to `bool[][]`.
- `satisfies(ty, bound)` returns true for a type that meets a bound.
- `unify(pattern, actual, vars, subst)` matches a type with parameters against a concrete type. Generic calls use it to find type arguments.

## 4. Resolution: `resolve.rs`

`Resolver::load` runs these steps in order.

1. Load. It reads the entry file, then every file that an import names, with a queue. `std/...` paths come from the sources built into the compiler (the `STD` table generated by `std_modules!` in `toolchain/frontend/check/src/resolve.rs`). Other paths go to the `Loader` function. The compiler reads from disk, and the language server prefers the text of open editors. The entry file is always file 0. The prelude is always loaded.
2. Collect. `collect` gives every declaration an entry in its table, with an empty body. It records each name in the file's namespace, `Env::own`.
3. Connect imports. `connect_imports` copies the named exports into `Env::imported`. A name that the module does not export gives an error, and the error lists the names that the module exports.
4. Resolve type bodies. `resolve_type_body` turns each `type` declaration into its `TypeDefKind`. An alias that refers to itself is still `Pending` during its own resolution. A `Pending` alias gives the error "refers to itself".
5. Resolve signatures. `resolve_signatures` resolves interfaces, then `impl` blocks, then the parameter and return types of every function. A method's generic list holds the `impl` parameters first, then its own.
6. Find infinite types. `check_recursive_types` rejects a struct or union that contains itself without an array, a pool or another heap type between.

A name in a file resolves in this order: the file's own declarations, then its imports, then the exports of the prelude. `Env::lookup` holds the rule.

## 5. Checking bodies: `bodies.rs`

`Checker::check_all` examines every `const` value, then every function body. For each body, it builds a typed `Body` from `typed.rs`.

### State

`FnCtx` holds the state of one function or lambda: its locals, its scopes, its return type, its `throws` type and its captured values. A lambda pushes a new `FnCtx` on top of the stack in `Checker::ctxs`.

A name in a scope is a `Binding`. `Local(id)` is a plain local. `Narrowed { local, ty }` is a local with a narrower type in this scope, after a comparison with `null`. A read of a narrowed local becomes `Narrow(Read(local))`.

### Expected types and conversions

`check_expr(expr, expected)` finds the type of an expression and reports its errors. An expected type steers literals:

- `255` with an expected `u8` becomes a `u8` literal. The checker makes sure that 255 fits in a `u8`.
- `"circle"` with an expected `"circle" | "rect"` becomes a literal type.
- `{ kind: "rect", ... }` with an expected union picks the case by its `kind` value, in `object_target`.
- `[]` takes its element type from the expected array type.

After that, `coerce(expr, target)` adds the implicit conversion as an explicit node:

| From | To | Node |
|---|---|---|
| A variant | A union that holds it | `Inject { variant }` |
| A union | A union with more variants | `Widen` |
| A string literal type | `string` | `ToString` |

Code generation never guesses a conversion. Every conversion is a node in the tree.

### Places and changes

`as_place(expr, write)` reads an expression as a place: a local, then field and index steps. With `write` true, it also enforces the rules for changes, in `check_writable`:

- `const` locals, value parameters, and `self` without `inout` cannot change.
- A value that a lambda captured cannot change.
- An array that a `for ... of` loop reads cannot change inside the loop. `FnCtx::iterating` records these arrays.
- A narrowed local cannot change.

A read of a place becomes `Read(place)`. A read of an expression that is not a place, such as `f().x`, becomes `Field(expr, index)`.

### Calls and generic inference

`check_args` examines the arguments of a call and infers the type parameters. It works in two passes.

The first pass takes every argument except lambdas with open parameter types. Each argument either gets the parameter type as its expected type, or `unify` uses its type to find type parameters.

The second pass takes the other lambdas. At this point their parameter types are known, so `(x) => x * 2` needs no annotation. Their result types can then decide more type parameters, such as `U` in `map<U>`.

After both passes, every type parameter must have a type, and each type must meet its bounds. Then each argument goes through `coerce`.

An `inout` parameter needs `&place` at the call. `check_exclusive` rejects two `inout` uses of one local in one call.

A method call goes through `call_method`. It first tries the receiver as a place, so an `inout self` method can change it. For a receiver of a type parameter, the method comes from an interface bound. The call then becomes `Callee::Interface`, and code generation finds the real method once the type is known.

### Lambdas and captures

`lookup_local` searches the scopes of the current `FnCtx`. If the name is not there and the context is a lambda, it searches the context around the lambda. A local from outside becomes a capture: a new local inside the lambda, plus the expression that gives its value outside. A lambda inside a lambda captures through each level.

### Null narrowing

`narrowings(cond)` returns two lists of locals that cannot be null. The first list applies to a true condition, the second to a false one. It understands `x != null`, `x == null`, `&&`, `||` and `!`. The checker applies them in these places:

- The branches of `if` and `? :`
- The right side of `&&` and `||`
- The rest of the block after an `if` whose branch always leaves, in `narrow_after`

### `match`

`check_pat` compares a pattern with the matched type. It returns a `Pat` and a `Cover`:

- `All` means the pattern matches every value.
- `Some(set)` means it matches every value of these union variants.
- `Partial` means it matches only some values.

`check_coverage` joins the covers of all arms. If a variant has no arm, the checker gives an error with the name from `case_name`.

### `throws`

A call to a function with `throws` is allowed only directly inside `try` or `catch`. The flag `allow_throw` carries this permission from `try` and `catch` to the call that they hold. `check_expr` resets it for every other expression. `call_throws` reads the error type of a call.

### Missing returns

`Block::diverges` in `typed.rs` returns true for a block that always leaves, through `return`, `throw`, `break`, `continue` or a `never` expression. A function with a return type must have a body that diverges. If the body can reach its end, the checker reports "function `f` does not return a value on every path".

## 6. The typed tree: `typed.rs`

The typed tree is the contract between the checker and code generation. Every `Expr` has a `Ty`. Every name points to a `LocalId`, a `FnId`, a `ConstId` or a `LambdaId`.

These parts of the design matter most:

- `Read(Place)` reads a place, and `Assign { place }` changes one. A `Place` is a root local plus `Proj` steps: `Field`, `Index` and `PoolSlot`.
- `Arg::Value` passes a copy. `Arg::Inout` passes a place.
- `Callee::Fn { id, targs }` calls a known function with its type arguments. `Callee::Value` calls a function value. `Callee::Interface` calls a method that depends on a type parameter.
- `Inject`, `Widen`, `Narrow`, `IsVariant` and `Cast` are the conversions.
- `Try` and `Catch` hold the call that can fail as their direct child.
- `Pat` patterns use variant and field indexes, not names.

## 7. The standard library

The standard library lives in `std/`. `include_str!` builds the files into the compiler. If an editor opens a file at `.../std/io.gl`, the checker treats the file as the module `std/io`, with the text of the editor.

Each file has up to two parts.

### Part 1: intrinsic declarations

```ts
export extern "intrinsic" {
  type Channel<T>
  function spawn(task: () => void): void
  impl<T> Channel<T> {
    send(self, value: T): void
  }
}
```

An `extern "intrinsic"` block declares things that the compiler builds in. Only the standard library can write such a block. It can hold three kinds of declarations:

- `type Name<T>` is an opaque type. Its values are a pointer to a runtime object.
- A function signature, such as `spawn`.
- An `impl` block with method signatures, such as `Channel.send`. It can also add methods to built-in types, such as `impl<T> T[]` and `impl string`.

The checker treats these signatures like any other function. Each one becomes a `FnDef` with `FnKind::Intrinsic(key)`. The key is the function name, such as `print`. For a method, it is the type and the method, such as `array.push`, `string.split` or `Channel.send`.

Each backend lowers these keys: `toolchain/backend/native/src/intrinsics.rs` and `toolchain/backend/llvm/src/functions.rs`. Many intrinsics call a function in the Gale runtime.

### Part 2: Gale code

The rest of each file is ordinary Gale. It compiles together with the user's program, and it builds on the intrinsics. Examples:

- `map`, `filter`, `sort` and `join` in the prelude use `push`, `length` and the index operator.
- `Map<K, V>` in the prelude is a plain Gale struct with an `impl` block. It is a hash table with open addressing (a collision goes to the next free slot), built on arrays and `hashOf`.
- `Pool<T>` in `std/pool.gl` is a plain Gale struct with slots and generation numbers.

For a new standard library feature, write Gale code first. That needs no change to the compiler. Use an intrinsic only for work that Gale cannot express.

### Types that the compiler knows

A few standard library types need special code generation. `Program::known` records their `TypeId`s:

- `Pool` and `Handle`, because `pool[handle]` is a place with run-time tests (`Proj::PoolSlot`).
- `Shared`, because the methods of the inner value also work on the `Shared`.
- `Mutex` and `Channel`.

### The prelude

`std/prelude.gl` is always loaded. Its exports are visible in every file without an import, through `Env::lookup`. Its `impl` blocks, such as `impl<T> T[]`, apply in every file, as all `impl` blocks do.

## 8. Code generation through LLVM: `llvm`

### The build

`build` in `lib.rs` runs these steps:

1. Create an LLVM context and module for the host computer.
2. `gen_entry` makes `gale_entry`, which calls `main`. If `main` fails, it prints the error and exits with code 1.
3. Generate functions from a queue until the queue is empty. `Gen::instance(id, targs)` gives the LLVM function for one function with one list of type arguments. A new combination goes on the queue. This queue is the monomorphization: each generic function gets one copy for each list of type arguments that the program uses.
4. Lambdas have their own queue. A lambda inside a generic function gets one copy for each set of type arguments of that function.
5. Make sure that the module is valid, with LLVM's verifier. An invalid module is a compiler bug, so the error message says "internal compiler error" and keeps the IR in a `.ll` file.
6. Optimize with `default<O1>`, or `default<O3>` for `--release`.
7. Write an object file. `toolchain/linker.rs` links it against the embedded Gale archive for that backend and the selected host libraries.

### Values in LLVM

`Gen::llty` gives the LLVM type of a Gale type:

| Gale type | LLVM type |
|---|---|
| `int`, `u8` and other whole numbers | `i64`, `i8`, and so on |
| `float`, `f32` | `double`, `float` |
| `bool` | `i1` |
| `string`, `T[]`, `*T`, opaque types | `ptr` to a runtime object |
| `void`, `null`, `never`, string literal types | `{}`, which has no data |
| A function type | `{ ptr function, ptr environment }` |
| A struct or object | A struct of the field types |
| A union | `{ i32 tag, [n x i64] payload }`, where the payload fits the largest variant |

A union's tag is the index of the variant in `Program::variants`. The payload holds the variant's value.

### Ownership in generated code

One rule keeps reference counts correct: every expression produces an owned value. The code that receives the value must store it, pass it on, or release it.

- `Read(place)` loads the value and calls `emit_copy`, which adds one owner to each heap object inside.
- `Let` stores the value in its local and adds the local to the current scope.
- At the end of a scope, `drop_scope` releases each local of that scope.
- `return` and `throw` release every scope of the function. `break` and `continue` release the scopes inside the loop.
- A value argument passes ownership to the called function. At its end, the function releases its parameters.
- Runtime functions only borrow their arguments. After a runtime call, the generated code releases the values that it owned.
- `temp` makes a hidden local for a value that must live until a scope ends, such as the value of a `match`.

`emit_copy` and `emit_drop` handle a string, an array or an opaque value with one runtime call. For a struct or a union, they call a generated helper.

### Generated helpers

`generator.rs` generates these helpers once for each type, on demand, and keeps them in a cache:

| Helper | What it does |
|---|---|
| `copy.T` | Adds one owner to every heap object inside a value |
| `drop.T` | Releases every heap object inside a value |
| `fmt.T` | Appends the text of a value to a string builder, for `print` and templates |
| `eq.T` | Compares two values for `==` |
| `hash.T` | Hashes a value for `hashOf` and `Map` |

A helper for a recursive type calls itself, through the cache. An array stores the `copy` and `drop` helpers of its element type in its header, so the runtime can copy and free elements.

### Changes and copy-on-write

`place_ptr(place, write)` computes the address of a place. For each `Index` step with `write` true, `make_unique` first gives the array its own buffer. If the reference count is 1, it skips the runtime call. Then `elem_ptr` compares the index with the length.

`pool_slot` implements `pool[handle]`. It finds the slot and compares the generation number. Then it makes sure that the slot holds a value, and it returns the address of the item.

### Calls

A Gale function takes value parameters by value and `inout` parameters as pointers. A function with `throws` returns `{ i1 failed, ok value, error value }`. `Try` and `Catch` read that struct.

A function value is `{ function pointer, environment pointer }`. Its function takes the environment first, then the parameters. A lambda without captures has a null environment. A lambda with captures allocates an environment object with a reference count, a drop function, and the captured values. A named function used as a value goes through a wrapper with the same convention, made by `fn_wrapper`.

Gale functions get names that start with `gale.`, so they cannot clash with C functions such as `main` or `sqrt`.

### Run-time checks

- Arithmetic on whole numbers uses LLVM's `with.overflow` intrinsics, in `checked`. Division also stops the program on a zero divisor, and on the signed minimum divided by -1.
- `Cast` makes sure that the value fits in the range of the new type.
- `panic_if` branches to a call of `gale_panic` with a message and a `file:line:col` location.

### Blocks that nothing reaches

After `return`, `throw`, `break` or a panic, `dead_block` starts a new block, so later code has a place to go. At the end of each function, `gen_body` gives every block without a terminator an `unreachable`. LLVM rejects a block without a terminator, so a missing `unreachable` gives an internal compiler error.

## 9. Gust: the `native` crate

The crate `native` turns the typed program into AArch64 assembly for macOS. Gust performs its own optimization and instruction selection. Portable kits use LLVM to assemble its output. The work has three steps:

1. `lower.rs` turns each function into MIR.
2. The passes in `opt/` make the MIR faster.
3. `arm64.rs` turns the MIR into assembly text.

Then `as` assembles the text and `ld` links the resulting object with the runtime. `lib.rs` runs these steps. `glc build --backend gust --emit-asm` keeps the assembly in a `.s` file.

### MIR

MIR is the mid-level intermediate representation, in `mir.rs`. A `Module` holds functions and data. A function holds blocks, and each block holds instructions and ends in one terminator: a jump, a branch, a switch, a return, or `Unreachable`.

MIR uses SSA form. In SSA form, each value has exactly one definition. Where paths join, a block takes parameters, and each jump to it passes arguments. MIR has no phi instructions.

A value is in one of three register classes: `I` for whole numbers and pointers, `F64`, and `F32`. A struct, a union or a closure lives in a slot. A slot is a piece of the stack frame. The code passes the address of the slot.

Each load and store names an area. An area is a part of memory that the optimizer can reason about alone:

| Area | What it holds |
|---|---|
| `Slot(n)` | Slot `n` of the function |
| `Inout(n)` | The memory behind the `inout` parameter `n` |
| `Frozen` | Memory that nothing changes while the function runs, such as a borrowed parameter |
| `RcCount` | Reference counts |
| `ArrLen`, `ArrCap`, `ArrData` | The length, the capacity and the elements of arrays |
| `Heap` | Other runtime objects |

A store to one area cannot change a load from another area. A call carries an `Effect` that lists the areas that the call can write. The optimizer uses these facts to keep a value in a register across a store or a call.

`GALE_DUMP_MIR=1` prints the MIR of each function after the optimizer.

### Lowering: `lower.rs`

`lower.rs` holds the `Lower` struct, and `Fb`, which builds one function. The other files help it:

| File | What it holds |
|---|---|
| `layout.rs` | The size and the offsets of each type, and the offsets inside runtime objects |
| `intrinsics.rs` | The MIR for each intrinsic of the standard library |
| `helpers.rs` | Generated functions that copy, drop, format, compare and hash values of one type |

The ownership rules differ from section 8. A function borrows its parameters and never drops them. Some reads also borrow the value, so they do not touch the reference count. These reads are a length, an index, a field, a comparison and a call argument.

The lowering also does a few things that only Gale makes safe:

- A copy of a struct or a union copies each field with its own type. Then the optimizer can put each field in a register.
- `s = s + x` and `s += x` on a string call `gale_str_append`. If `s` holds the only reference, the runtime adds the bytes in place and grows the buffer by doubling. A loop of appends then copies each byte a constant number of times.

### The optimizer: `opt/`

`opt/mod.rs` runs the passes in a fixed order. First it runs the function passes on each function. Then it runs five module passes. After each module pass, it runs the function passes again.

The function passes, in order:

| Pass | File | What it does |
|---|---|---|
| Promote slots | `mem2reg.rs` | If the address of a slot does not escape, puts each field of the slot in its own SSA value |
| Simplify | `simplify.rs` | Folds constants, removes dead code, merges blocks, removes block parameters that nothing reads, and threads jumps |
| Cheaper operations | `strength.rs` | Divides by a constant with a multiply and shifts. Checks `x * 2` as `x + x` and `x * 3` as two additions |
| Value numbering | `gvn.rs` | Gives one value to equal computations. Reuses a loaded value until a store or a call can change its area |
| Loop motion | `licm.rs` | Moves work that does not change in a loop to the block before the loop |
| Sinking | `sink.rs` | Moves work into the one branch that needs it |
| Ranges | `range.rs` | Removes overflow checks and bounds checks that can never fail |
| Loop rotation | `rotate.rs` | Moves the loop test to the end of the loop, so each round runs one branch |
| Tail duplication | `dup.rs` | Copies a small shared block into each block that jumps to it |
| Block layout | `layout.rs` | Orders the blocks so that the likely successor comes next |
| Late definitions | `sched.rs` | Moves the instruction that makes a new loop value to the end of its block. Then the old and the new value can share a register, and the jump needs no copy |

The module passes:

| Pass | File | What it does |
|---|---|---|
| Closure specialization | `specialize.rs` | Some closure arguments are fixed in the source, such as the lambda of `sortBy`. For each one, the pass makes a copy of the called function. In the copy, the call through the closure becomes a direct call |
| Self-inlining | `inline.rs`, `run_self` | Copies a small recursive function into itself, one level deep |
| Inlining | `inline.rs`, `run` | Copies small functions into their callers |
| Frozen arrays | `frozen.rs` | Gives the area `Frozen` to loads of arrays behind a borrowed parameter |
| Unroll and jam | `jam.rs` | Runs two rounds of an outer loop side by side, when the inner loop has no side effects |

Some of these passes use facts that only Gale gives:

- A borrowed parameter cannot change while the function runs. Its loads use the area `Frozen`, so loop motion can move them out of a loop.
- After a copy-on-write test makes an array unique, the array stays unique until the program copies it. If nothing in a loop can copy the array, loop motion moves the test out of the loop.
- With no `spawn` in the program, reference counts need no atomic instructions.
- Unroll and jam starts round B before round A ends. Only work without side effects runs early. If a check of B fails, the code drops B's work, finishes A, and runs B again in the original loop. The failed check then gives the same message as before.

To find the pass that breaks a program, turn passes off with these environment variables. Each one takes any value:

| Variable | What it turns off |
|---|---|
| `GALE_NO_OPT` | All passes |
| `GALE_NO_INLINE`, `GALE_NO_SELF`, `GALE_NO_SPEC` | Inlining, self-inlining, closure specialization |
| `GALE_NO_SINK`, `GALE_NO_RANGE`, `GALE_NO_ROTATE`, `GALE_NO_DUP`, `GALE_NO_LAYOUT` | One function pass each |
| `GALE_NO_THREAD` | Jump threading in `simplify.rs` |
| `GALE_NO_SCHED`, `GALE_NO_FROZEN`, `GALE_NO_JAM` | Late definitions, frozen arrays, unroll and jam |

`GALE_DEBUG_RANGE=1` prints each round of the range pass.

### The code generator: `arm64.rs`

The code generator works on one function at a time, in three steps.

Instruction selection turns each MIR instruction into machine instructions. Each machine instruction is a text template with places for registers. It also does these things:

- A comparison that only feeds a branch becomes one `cmp` and one `b.cc`. A test of one bit becomes `tbz` or `tbnz`.
- A load or a store of an array element uses the addressing form `[base, index, lsl #k]`.
- A constant that fits one instruction is made again at each use. Then it does not hold a register.
- Reference counting and `push` have short inline paths. The slow paths call trampolines. A trampoline is a small function that saves the registers and calls the runtime.

Register allocation gives each value a register or a stack place. It is a linear scan over live ranges. A live range can have holes. If the ranges of two values do not overlap, the two values can share a register. A value that lives across a call gets a callee-saved register. When registers run out, the value with the smallest weight goes to the stack. The weight counts uses, and a use in a loop counts 10 times as much as a use outside it.

Emission writes the text. It skips a jump to the next block. If a value only goes into an argument register, emission makes the value in that register. A block of edge moves that the allocator made empty becomes a direct branch. A function that calls nothing and keeps nothing on the stack gets no frame.

Each run-time check branches to a stop block at the end of the function. The stop block calls `gale_panic` with the same message and source location as the `llvm` back end.

### How to find a bug in the native back end

1. Build the program with `--backend llvm`, and compare the outputs.
2. Build it with `GALE_NO_OPT=1`. If the bug goes away, it is in a pass.
3. Turn passes off one at a time with the variables in the table above.
4. Look at the MIR with `GALE_DUMP_MIR=1`, and at the assembly with `--backend gust --emit-asm`.

The script `bench/run.py` also compares the outputs of the two back ends on each benchmark program.

## 10. The runtime: `runtime/*.gl`

Register each embedded `std/<name>.gl` under its public module in `std_modules!` in `toolchain/frontend/check/src/resolve.rs`. Only operations needing compiler lowering use intrinsics. `extern "C"` describes the calling convention between independently compiled Gale modules and for declared system services. `interop/c/gale.h` documents the matching source ABI for optional external objects; these are never discovered automatically.

`toolchain/driver/build.rs` uses the checker and code generators as build dependencies, not an installed compiler. It emits runtime objects per enabled host backend and creates a fresh `libgale.a` under Cargo's private `OUT_DIR`. The platform, entry and core objects omit the implicit prelude. The compiler embeds these archives. `glc::compile` extracts only the selected archive in a private directory for each link. `--emit-object` and `--no-runtime` omit it. See [standalone hello](../tests/standalone/hello.gl) and the [archive checks](../toolchain/driver/tests/objects.rs).

`toolchain/linker.rs` drives the system linker. Apple silicon uses the SDK, `as` and `ld`; the fallback driver handles other hosts and sanitizer linkage. HTTP uses macOS Security/CoreFoundation or Linux OpenSSL. JSON has no network or foreign parser dependency.

`glc` links the Gale project manager and Rust compiler into a single executable. The [Rust entry point](../toolchain/driver/src/main.rs) handles single files directly and calls `gale_start` for project commands. The [Gale build module](../tools/glc/src/build.gl) calls back through `glc_compile` with borrowed, NUL-terminated arguments. The driver returns a status without launching another compiler. The application `main` lives in [its own archive member](../runtime/entry.gl) so the linker skips it when Rust provides `main`.

`gale-lsp` uses a `#![no_main]` target to let Cargo package the Gale server. On Linux, even an empty Rust target can pull in allocator glue, startup hooks and unwinding tables. For the editor server only, [`bootstrap::tool`](../toolchain/driver/src/bootstrap.rs) directs the compiler driver through a [build-time input filter](../toolchain/driver/linux-link/ld.bfd). It drops rustc-generated inputs **before** invoking the system linker, preserving the system startup files, Gale object and matching `libgale.a`. The `--gale-tool` marker makes an accidental bypass a link error. Neither application builds nor the compiler and query helper use this filter. [The Linux gate](../tests/linux-llvm.sh) checks the resulting symbols, dynamic dependencies and the actual archive used by the installed compiler.

`toolchain/frontend/check/src/project.rs` reads `gale.toml` independently of the CLI. Project commands validate the dependency graph; import resolution binds `pkg/alias` to the library entry from the nearest manifest to the importing file. `glc` and editor type checking use the same resolver. Only `glc run NAME` starts an explicitly declared task.

### Objects

Every heap object starts with a 64-bit reference count. The count is atomic, so tasks can share objects safely. A negative count marks an object that never goes away, such as a string literal in the program's constant data.

| Object | Layout |
|---|---|
| String | `rc`, `len`, then the bytes and a 0 byte |
| Array | `rc`, `len`, `cap`, `elem_size`, `copy`, `drop`, then the elements |
| Object with a drop function | `rc`, `drop`, then the data. Used for closure environments, `Shared`, `Mutex` and `Channel` |

The offsets in `toolchain/backend/native/src/layout.rs` and `toolchain/backend/llvm/src/generator.rs` must agree with `runtime/core.gl`, `runtime/values.gl` and the interop declarations in `interop/c/gale.h`.

### Main parts

- `gale_retain` and the release functions update the counts. The last release frees the object, and frees what it holds through the drop function.
- `gale_array_unique` copies a shared array before a change. `gale_array_push_slot` and the other array functions call it first.
- The string builder, `gale_sb_*`, collects text for `print` and templates. `gale_sb_f64` prints numbers as JavaScript does.
- `gale_spawn` starts a thread. `main` joins every thread before the program exits.
- `runtime/task.gl` owns the FIFO queue and transfers element ownership under pthread mutexes and condition variables. Destruction drops unread values exactly once.
- `main` stores the arguments, calls `gale_entry`, then joins the threads.

### Finding memory bugs

`alloc` and `free` count tracked Gale allocations. If `GALE_LEAKCHECK` is set, the program prints the count at normal exit. The fixture runner checks these counts on successful programs. This does not count memory allocated internally by the operating system or TLS library. `GALE_SANITIZE=address` enables sanitizer linkage on the LLVM path; instrumentation of the prebuilt runtime is separate.

## 11. Editor support

`tools/lsp` handles stdio framing, open documents, UTF-16 positions and result formatting. It invokes the sibling `gale-query` with byte offsets and private source overlays. `check::check` supplies diagnostics and prefers open buffers to disk.

`analysis::Analysis` gives completion, hover, go-to-definition and the outline. It works on one file, and it guesses types from annotations, literals and signatures. It is fast, and it works on incomplete code. It inserts a placeholder at the cursor, so half-typed code still parses.

The VS Code extension uses a TextMate grammar for colors. The Zed extension uses the Tree-sitter grammar in `editors/tree-sitter`. Neither grammar is the real parser, so each can color some rare code differently from the compiler.

## 12. Tests

| Command | What it tests |
|---|---|
| `cargo test -p syntax` | The lexer and the parser, and `tests/syntax/accept` and `tests/syntax/reject` |
| `cargo test -p check` | The examples, `tests/run` and the standard library have no type errors. Each `tests/check/reject` file gives its error |
| `cargo test -p glc` | Builds and runs `tests/run` and `docs/examples`, and compares the output |
| `cargo test -p language-server` | Completion, hover and the outline, and a full language server session |
| `npm test` in `editors/vscode` and `editors/tree-sitter` | The two grammars |

## 13. How to add a feature

### A new standard library function in Gale

1. Write the function in the right file in `std/`, with `export`.
2. Add a test program to `tests/run/`.
3. Add it to `docs/std.md`.

### A new intrinsic

1. First show why ordinary Gale or an existing system binding cannot implement the operation. Declare only that primitive in an `extern "intrinsic"` block in `std/`.
2. Implement its lowering in `toolchain/backend/native/src/intrinsics.rs` and `toolchain/backend/llvm/src/functions.rs`.
3. If it needs runtime support, export a Gale function from `runtime/` using the same calling convention on both backends. Add its signature to the LLVM `RUNTIME` table in `generator.rs`. The table uses one letter for each type: `p` pointer, `l` i64, `i` i32, `b` bool, `c` u8, `d` f64 and `v` no value.
4. Add a test program to `tests/run/`.

### A new type error

1. Add the new rule to the right function in `bodies.rs`. Use `err_help` to give the reader a next step.
2. Add a file to `tests/check/reject/`. Its first line is `// error: ` and the message text.
3. Run `cargo test -p check`.

### New syntax

1. Add the node to `ast.rs`, and parse it in `parser.rs`. Add a parser test.
2. Add its type rules to `bodies.rs`. If no node in `typed.rs` fits, add one.
3. Generate code for the new node in both `native` and `llvm`.
4. Update both editor grammars and run their tests. Then run `editors/zed/setup.sh`.
5. Add the feature to the handbook.

### A new run-time check

1. Call `panic_if` in `functions.rs` with the condition, a message and the span.
2. Add a test file to `tests/run/` whose first line is `// panic: ` and the message.
3. Add the message to the table of run-time errors in chapter 19 of the handbook.

## 14. Known limits in the implementation

- A `const` value is generated again at each use. For a literal this costs nothing. For an array, each use allocates.
- An object type without a name sorts its fields by name. Its layout and its printed text follow that order.
- Methods have no visibility rule. `export` on a method has no effect.
- Every reference count update is atomic, also in programs without tasks.
- An interface works only as a bound, so code generation has no dynamic dispatch.
- The Tree-sitter grammar does not track line breaks. It reads `f` followed by `(x)` on the next line as one call.
