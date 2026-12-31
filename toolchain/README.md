# How Gale builds a program

1. [syntax](frontend/syntax/src/) reads Gale source. [check](frontend/check/src/) resolves names and produces a typed program.
2. [glc](driver/src/) selects one backend. Both consume the same typed program and produce machine code for the host.
3. The linker combines the program with its matching [Gale runtime](../runtime/) and system libraries.

| Backend | Code | When to use it |
|---|---|---|
| LLVM | [llvm/](backend/llvm/) generates LLVM IR | Default on supported macOS and Linux hosts. |
| Gust | [native/](backend/native/) optimizes Gale's own intermediate representation and emits ARM64 assembly | `glc run --backend gust` on Apple silicon macOS. `native` remains an alias and the internal crate name. |

The compiler is written in Rust. The [project CLI](../tools/glc/), [standard library](../std/) and runtime are written in Gale. The [language server](../tools/lsp/) uses [Rust compiler queries](language-server/). Building these tools in Gale is a step toward [self-hosting](../ROADMAP.md), not yet a self-hosted compiler.

See [external functions and intrinsics](../interop/), [compiler internals](../docs/internals.md) and the [source build instructions](../README.md#build-gale-from-source).
