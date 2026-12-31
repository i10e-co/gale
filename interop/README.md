# Where does an `extern` declaration get its implementation?

`extern` tells you to look outside the declaration. The word after it tells you where to look. It does **not** mean that Gale translates your program into C.

| Declaration | Meaning | Follow the implementation |
|---|---|---|
| `extern "intrinsic" { … }` | The compiler knows how to translate this operation. | [`print` in std/io.gl](../std/io.gl) → [Gust](../toolchain/backend/native/src/intrinsics.rs) or [LLVM](../toolchain/backend/llvm/src/functions.rs). A backend can emit instructions or call the runtime. |
| `extern "C" { … }` | A function with this name and calling convention is supplied at link time. | [`std/command`](../std/command.gl) calls `gale_command_run_streaming` in [Gale's runtime](../runtime/command.gl). The [Linux bindings](../runtime/linux.gl) call `__errno_location` in the system C library. |
| `type T = extern "C" { … }` | Lay out fields in declaration order with C-compatible alignment and padding. No function is called. | [`PollFd` in runtime/terminal.gl](../runtime/terminal.gl) describes data shared with the OS. |

An **intrinsic** is not an ordinary library function you can implement by adding a declaration. Prefer ordinary Gale code unless the compiler must understand the operation. See [adding an intrinsic](../docs/internals.md#a-new-intrinsic).

The **C ABI** is an agreement about how to pass arguments, return values and lay out data. Both sides can be written in Gale. Calls to external C functions require `unsafe`: the caller must check the signature, pointer validity, lifetime and ownership. Intrinsics have their own rules: `sizeOf` is safe; raw memory access is not. See [std/memory](../std/memory.gl).

## Linking a C adapter

Use [c/gale.h](c/gale.h) from the same compiler revision when an adapter handles Gale runtime values. It describes the interface; the implementation is in [runtime/](../runtime/). From the repository root, given your own adapter and app:

```sh
cc -O2 -I interop/c -c adapter.c -o adapter.o
glc build app.gl --link-object adapter.o
```

The [interop tests](../toolchain/driver/tests/objects.rs) include a complete adapter. The [generated Tree-sitter C parser](../editors/tree-sitter/src/parser.c) is unrelated: editors use it for syntax highlighting. The [compiler parser](../toolchain/frontend/syntax/src/parser.rs) is written in Rust.
