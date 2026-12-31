# Runtime migration history

Historical notes from before the public preview. Some checks require private revisions. See the [current roadmap](../../ROADMAP.md) for future work.

**Goal:** Make Gale powerful enough to implement its own standard library and runtime without making everyday Gale programming any more complicated. Rust builds the language. Gale builds everything you write with it.

**Status:** The runtime, standard library, `glc` and `gale-lsp` are Gale programs. Rust is used for compilation, including analysis queries, and build-time packaging. It is not linked into generated applications. “Today” in the original plan below refers to the starting revision `e57d830`. The proposed directory trees describe layers, not required file names. See the [standard library reference](../std.md), [compiler internals](../internals.md) and [standard library architecture](../stdlib-architecture.md).

## Implementation and evidence

| Phase | Delivered | How to check it |
|---|---|---|
| 0 | [Pinned ABI inventory](../../bench/runtime-inventory.tsv) and [original measurements](../../bench/runtime-baseline.json) | `python3 bench/runtime_inventory.py` verifies the original 104 exports including `main`, 60 intrinsic operations and three types. `--current` reports zero Rust runtime lines and exports. |
| 1 | [Gale JSON](../../std/json.gl), including typed errors, reusable documents and the original helpers | `tests/run/json*.gl`; 92,262 differential cases per backend matched the Rust reference. |
| 2 | [Memory primitives](../../std/memory.gl), native records, inline arrays, native exports and no-prelude compilation | `tests/run/inline_layout.gl` builds an arena and binary records. `inline_os.gl` binds a pipe. `tests/check/reject` and `toolchain/driver/tests/objects.rs` cover misuse and ABI compatibility. |
| 3–4 | [Entry and ownership](../../runtime/core.gl), [values](../../runtime/values.gl), [decimal formatting](../../runtime/decimal.gl), Darwin/Linux bindings and OS resources | `tests/standalone/hello.gl` prints `Hello, Gale!` without a runtime. Numeric differential: 89,879 matches per macOS backend. |
| 5–6 | Gale standard modules, [threading and channels](../../runtime/task.gl), [command execution](../../runtime/command.gl) and [terminal](../../runtime/terminal.gl) | `tests/run/task_ownership.gl` covers temporary owners, nested shutdown and unread values; `memory_atomic.gl` checks contention. Wisp drives real pseudoterminals and child cancellation. |
| 7 | [Bounded HTTP/1.1](../../std/http.gl), cancellable streaming and origin-bound reuse, with no libcurl | `tests/run/http*.gl`, `tests/http_tls.py` and `tests/http_stream_secure.py` exercise local peers, certificate rejection, hostname checks and reuse. Wisp requires clean provider and HTTP completion before releasing tools. |
| 8 | [Bootstrap](../../toolchain/driver/build.rs) produces one fresh archive per enabled backend | The object tests compare each of nine archive members byte-for-byte to the freshly compiled Gale objects. They also check standalone output and exclusion of unrelated services in a terminal-only probe. |
| 9 | [Project manager](../../tools/glc/src/main.gl), `fmt`, `doc`, `test`, `bench`, `install` and [editor server](../../tools/lsp/src/main.gl) | Both are ordinary `gale.toml` packages. `glc` invokes `galec`; `gale-lsp` invokes `gale-query` for compiler analysis. The installable tools do not require Rust or Cargo on PATH. |

**Boundary.** The compiler still emits machine operations, layout-dependent copy/drop code and calls into Gale. Twenty new primitives cover memory, layout, callbacks, atomics and word arithmetic. `clock`, `sleep`, `Channel.sender` and `Shared.clone` no longer need special lowering. The header `runtime/gale.h` declares the optional foreign ABI. The generated Tree-sitter C parser belongs to the editor grammar, not the compiler or runtime. `serde_json` in the compiler query helper is not the implementation of `std/json`.

**System dependencies.** The runtime calls the host allocator, libc/POSIX (files, processes, clocks, terminal, sockets and pthreads) and math routines. `strtod` handles the bounded full-precision and platform-specific float fallback; `strtoll` preserves host-specific leading-NUL behavior. HTTP adds Security/CoreFoundation on macOS or OpenSSL on Linux. OS and TLS internals are outside the Gale allocation counter. There is no application-specific platform shim or custom cryptography.

### Clean bootstrap and installation

The following results use the tool and archive names from the tested revisions, before the rename to Gale.

**macOS (Apple M1, native and LLVM).** A fresh clone of `c372fb6` contained no `target/`, runtime Rust source or `.a` file. Neither `gs` nor `glrsc` was on PATH. Cargo used locally cached compiler dependencies offline, **not** a cached Glrs runtime. `cargo test --locked --release --workspace --features llvm` passed (74 tests, zero failures), followed by an isolated `./install.sh --llvm`. Both backends also passed all 23 frozen contracts, including six expected panics. The program tests run 48 fixtures and 11 examples per enabled backend and require `live allocations: 0` on normal return.

- Both standalone executables imported only `write` and the system loader stub. The installed CLI and bundled language server, plus both tools built directly from their manifests on each backend, linked only libSystem. The 12 CLI integration tests, full stdio editor session, packaged VS Code server and 119-file Tree-sitter check passed.
- With `cargo`, `rustc` and standalone `glrsc` off PATH, the installed `gs` built Wisp. Wisp passed its Glrs test and **44/44 integration tests per backend**. Provider fixtures used loopback, not live accounts. On the original migration build (`ab0c423`), the only project inputs to `ld` were `module.o` and `libglrs.a`. SHA-256 matched each backend's clean archive. Members were `darwin`, `core`, `values`, `task`, `fs`, `terminal`, `command`, `net` and `http` objects. Neither backend links a Rust runtime, libcurl or libiconv.

**Linux (ARM64, LLVM).** `bash tests/linux-llvm.sh ../wisp` passed on `399640b` (same compiler as `c372fb6`). This was a Linux-hosted build, not a cross-link. An unprivileged Debian container cloned the committed sources into an empty directory with external networking disabled. It had Rust 1.100.1, the locked crate sources, LLVM 23.1.8 and OpenSSL 3.5.10, but no Glrs installation, `target/`, prebuilt objects or runtime archives. The [gate](../../tests/linux-llvm.sh) installs into a private prefix, verifies the installed files, moves the build directory out of reach and exercises the installed tools. Omit `../wisp` to run just the language and tool suites.

- **73 workspace tests passed, 0 failed** (LLVM is the supported Linux backend). Both local HTTPS suites, all six Glrs tool tests, 12 CLI integrations, the Wisp Glrs test and **44/44 Wisp integrations** passed. All 13 explicit allocation reports were zero, in addition to the reports checked inside the program tests. The checkout remained clean.
- The installed compiler linked the exact freshly built `libglrs.a` for hello, both HTTPS probes and Wisp. `cmp` checked bytes during each link; the archive SHA-256 on this host was `e5a66c95b9a8fe1a8c216a9cabfc8e652f19c7767732b7cce8e32a78e098e243`. Wisp's only shared libraries were libc, libssl and libcrypto. Both `gs` and `glrs-lsp` had a Glrs entry point, **no Rust runtime or unwind symbols**, and only libc as a shared dependency.
- A separate plain `./install.sh` and VS Code `npm run bundle-server` produced the compiler and editor pairs. Moving only the four executables to a second Linux container without Cargo, Rust, a Glrs checkout or build cache preserved their hashes. The stdio editor session, `gs init/check/test/build/run`, Wisp build and `gs task integration` all passed without a backend override.
- Earlier cross-generated Linux runs also covered emulated x86-64, including PTY restoration and OpenSSL. Four leading-NUL integer cases differed from Darwin but matched the previous Linux `strtoll` behavior. This is runtime coverage, separate from the ARM64 host bootstrap.

To repeat the **macOS** consumer checks with an installed pair (run `./install.sh --llvm` from the compiler checkout first):

```sh
glc run --manifest-path tools/glc/gale.toml integration
for backend in native llvm; do
  for tool in glc lsp; do
    GALE_LEAKCHECK=1 glc test --release --backend "$backend" --manifest-path "tools/$tool/gale.toml" || exit 1
  done
  (cd ../wisp && glc check && GALE_LEAKCHECK=1 glc test --release --backend "$backend" &&
    GALE_BACKEND="$backend" glc run integration) || exit 1
done
```

### Measurement review

Phase 0 reference → range of two seven-run batch medians on the same machine, flags and source hashes. RSS is KiB; throughput is launches, items, words or local Wisp commands per second respectively. The Wisp snapshot is the original **buffered** application in both columns, isolating the toolchain change.

| Backend / program | Bytes | Peak RSS | Build ms | Startup ms | Units/s |
|---|---:|---:|---:|---:|---:|
| Native hello | 477976 → 54280 | 1408 → 1264–1280 | 95.8 → 93.5–95.2 | 1.817 → 1.592–1.745 | 550 → 573–628 |
| Native strings | 478936 → 74168 | 2016 → 1808–1824 | 94.3 → 98.0–99.1 | — | 2619801 → 3252146–3276290 |
| Native wordcount | 497928 → 74632 | 1712 → 1520 | 111.1 → 117.3–118.9 | — | 4931568 → 5239304–5248582 |
| Native Wisp | 1151176 → 633640 | 6320 → 5984–6000 | 1372.0 → 1254.7–1453.7 | 5.798 → 5.614–6.179 | 5647 → 5500–5849 |
| LLVM hello | 477160 → 51608 | 1408 → 1264 | 72.7 → 65.1–67.6 | 1.793 → 1.593–1.624 | 558 → 616–628 |
| LLVM strings | 479096 → 52408 | 2448 → 2208–2368 | 79.1 → 72.8–72.9 | — | 1201322 → 1407848–1408314 |
| LLVM wordcount | 495448 → 68808 | 1728 → 1504 | 94.3 → 99.1–100.7 | — | 2970191 → 3547961–3551107 |
| LLVM Wisp | 987112 → 447864 | 6400 → 5952–6000 | 1176.3 → 1264.0–1603.4 | 5.687 → 5.659–5.959 | 5721 → 5521–5986 |

**Decision: retain the migration.** Both `--compare` runs returned 1 for review, not a clean performance pass. The 23 frozen contracts (six intentional panics) passed on each backend. All 16 measured links contained only the new archive and expected system libraries. The new archive replaces `libglrs_runtime.a`; only Wisp added Security/CoreFoundation in place of libcurl. Keep the original thresholds and reference unchanged.

To investigate timing flags, alternate the original hash-verified tools and the new pair on the same inputs. Across 15 paired runs, native Wisp startup was 5.85 → 5.72 ms, RSS 6.19 → 5.86 MiB and throughput 5691 → 5723 commands/s. LLVM was 5.75 → 5.61 ms, 6.22 → 5.83 MiB and 5942 → 6036 commands/s. Across nine build rounds, native Wisp went from 1375 to 1252 ms, but LLVM went from 1177 to 1269 ms. Direct LLVM `glrsc` took 1261 ms, so most of that cost remains without the project manager. Native strings and both wordcount builds cost about 1–3 ms more. Revisit LLVM compilation separately rather than trade away runtime checks.

Two other measurements answer different questions:

- **JSON:** 50,000 native parses of a 185-byte event, seven interleaved samples. One lookup cost 50 → 91 ms. Six lookups using one document instead of six compatibility calls cost 315 → 126 ms and 1760 → 1472 KiB peak RSS. Reuse the document for repeated access; there is no universal speedup.
- **Current Wisp vs buffered snapshot**, both built with the final native compiler: `python3 benchmarks/native_stream.py BUFFERED STREAMING` with 2,081,023 loopback SSE bytes and a 250 ms gap. Median first visible text 312.74 → 44.91 ms, peak RSS 16.03 → 7.61 MiB and Ctrl+C to idle 81.12 → 81.33 ms. This compares client versions, not model speed or quality.

## 1. Where we are today

| Component | Current implementation | Target |
|---|---|---|
| Parser and type checker | Rust | Rust |
| Native code generator | Rust | Rust |
| Optimizer | Rust | Rust |
| Memory management | Rust + compiler | Gale + compiler |
| Strings and arrays | Rust + compiler | Gale + compiler |
| Maps and collection algorithms | Gale | Gale |
| JSON | Rust (`serde_json`) | Gale |
| HTTP | Rust + libcurl | Gale |
| TCP | Rust | Gale |
| Filesystem | Rust | Gale |
| Process execution | Rust | Gale |
| Terminal | Rust | Gale |
| Concurrency | Rust | Gale |
| Application entry point | Rust | Gale |
| Project management (`glc`) | Rust | Eventually Gale |

At `e57d830`:

- **2,282 lines** of Rust runtime implementation in `runtime/*.rs`.
- **898 lines** of Gale standard library source in `std/*.gl`, including declarations.
- **103** Rust runtime functions exported with `#[no_mangle]`, in addition to the process entry point exported as `main`.
- **83** of those 103 function names were present in the inspected native Wisp release executable on Apple silicon macOS.

We eliminated our C runtime implementation but replaced it with a Rust runtime. Both backends link the same prebuilt Rust archive into applications. The fact that an installed `glc` works without Cargo on the user's machine does not mean the generated program is free of Rust runtime code.

## 2. The destination

### Today

```text
                 Rust
    ┌─────────────────────────────┐
    │ Compiler                    │
    │ Optimizer                   │
    │ Native code generator       │
    └──────────────┬──────────────┘
                   │
             Gale application
                   │
             Gale stdlib
                   │
             Rust runtime
                   │
            System libraries
                   │
             Operating system
```

### Target

```text
                 Rust
    ┌─────────────────────────────┐
    │ Compiler                    │
    │ Optimizer                   │
    │ Native code generator       │
    └──────────────┬──────────────┘
                   │
                   ▼
                 Gale
    ┌─────────────────────────────┐
    │ Applications and packages   │
    ├─────────────────────────────┤
    │ Standard library            │
    ├─────────────────────────────┤
    │ Runtime and memory          │
    ├─────────────────────────────┤
    │ Platform bindings           │
    └──────────────┬──────────────┘
                   │
          Supported OS interfaces
                   │
            Operating system
```

The compiler understands how to generate machine instructions. It shouldn't need to understand how to parse JSON, manage a socket or execute a subprocess. Moving library implementations from the Rust runtime into Rust compiler intrinsics would not meet the goal.

Gale owns the implementation of its runtime and standard library. Calling supported operating-system services and vetted security libraries through explicit bindings is allowed. Rewriting the compiler itself in Gale is a separate decision.

## Phase 0 — Establish the baseline

**Goal:** Make the migration measurable before changing anything.

- Inventory every Rust runtime function and its consumers, including calls emitted by the compiler rather than declared in `std/`.
- Freeze existing observable behavior through tests, including failure cases.
- Establish performance and memory baselines for representative programs and Wisp.
- Classify every intrinsic as essential, replaceable or unnecessary.
- Identify which operations each backend already generates directly.

Track these metrics throughout the migration:

| Metric | Target |
|---|---|
| Rust runtime source | 0 lines |
| Rust runtime functions required | 0 |
| Rust runtime archive linked into applications | None |
| Standard library implementation | 100% Gale-owned |
| Existing behavioral tests | 100% passing |
| Tracked memory leaks | 0 |
| Wisp startup and memory | No material regression |
| Runtime dependencies for unused features | None |

Use the same target, build flags, fixtures and workloads before and after each change. Record release binary size, build time, startup latency, throughput and peak resident memory separately. Establish acceptable variation from repeated baseline runs before setting performance thresholds. Inspect static link inputs as well as dynamic dependencies.

**Reference evidence (`34761b1`).** The [inventory](../../bench/runtime-inventory.tsv) covers 103 Rust exports plus `main`, 60 intrinsic functions/methods and three intrinsic types. Essential means the operation still needs compiler or ABI support, not Rust; replaceable means Gale can take over at the stated gate; unnecessary means no dedicated intrinsic/export is needed. Backend sites are relative to `toolchain/{native,llvm}/src`, before optimization. Both emit literal addresses, length loads, checked indexing and typed copy/drop helpers. Native also inlines retain, single-threaded decrement and unique-array fast paths. Large copies and floating remainders can use system `memcpy` and `fmod[f]` (LLVM first emits IR operations).

```sh
python3 bench/runtime_inventory.py                 # verify against git archive; --write regenerates
python3 bench/runtime_inventory.py --current       # implementation coverage, intrinsic classes and system bindings
# Use one LLVM-enabled pair for both backends, or pass separate glc paths.
glc_bin=$(command -v glc)
python3 bench/runtime_baseline.py --native "$glc_bin" --llvm "$glc_bin" --contracts-only
python3 bench/runtime_baseline.py --native "$glc_bin" --llvm "$glc_bin" \
  --wisp "$WISP_SNAPSHOT" --compare bench/runtime-baseline.json
```

The [runner](../../bench/runtime_baseline.py) needs Python 3.11+, Apple silicon macOS, local Git history and prebuilt `glc` binaries (`--native`, `--llvm`). Set `WISP_SNAPSHOT` to the matching Wisp project: `gs.toml` and `native/*.gl` were uncommitted and are pinned by content hash, not Wisp HEAD. The [measurements](../../bench/runtime-baseline.json) record compiler hashes, link inputs, object imports and dylibs. Both backends replay the archived `tests/run` output and panic contracts with a mandatory zero leak report on normal return.

Seven interleaved release builds and launches per backend follow warm-ups. Startup is spawn-to-exit for hello and a fresh Wisp `--new` with `/exit`, not interactive readiness. Throughput and per-child peak RSS include process lifetime: strings, word counts and 320 local Wisp commands in an isolated home, without providers. Compare like-for-like medians; investigate added libraries and repeat adverse shifts beyond three baseline median absolute deviations (any increase for a constant size). Results go to `target/baseline-work/result.json`.

**Exit condition:** Every runtime dependency has a consumer, a reason to exist and a removal or replacement criterion. The baseline can be reproduced on both backends where supported.

## Phase 1 — Prove the concept with JSON

**Goal:** Replace a meaningful Rust dependency using ordinary Gale.

JSON is the ideal first candidate because it requires no operating-system access. Currently, `std/json.gl` is essentially a wrapper around two Rust functions. Implement:

- Tokenization and parsing
- Serialization and string escaping
- Unicode handling
- JSON Pointer
- Typed errors
- Parse-once document access

Proposed usage:

```typescript
import { parse } from "std/json"

const document = try parse(response.body)
const name = document.string("/user/name")
```

Maintain compatibility with `quote`, `getRaw` and `getString` while migrating consumers. Test malformed input, escapes, missing values, JSON `null`, numbers, nesting limits and pointer lookup against the current implementation.

Today, Gale reparses the entire JSON document on every lookup. Wisp makes numerous lookups for each provider response. A Gale implementation that parses once could outperform the existing Rust-backed implementation. Measure repeated lookups, end-to-end parsing and peak memory rather than assuming a speedup.

**Exit condition:** Remove `serde_json` from the runtime without breaking Wisp or existing JSON behavior.

## Phase 2 — Make Gale systems-capable

**Goal:** Give Gale the vocabulary needed to implement its own foundations.

Gale already has raw pointer types, `unsafe` blocks, fixed-width integers and foreign-function declarations. Complete and verify these capabilities on both backends. Add new operations only when an implementation demonstrates why the existing ones are insufficient.

| Capability | Why |
|---|---|
| Typed pointer reads and writes | Implement memory management |
| Pointer arithmetic | Navigate buffers |
| `sizeOf<T>()` | Allocate correctly sized objects |
| `alignOf<T>()` | Respect CPU alignment requirements |
| Explicit memory layouts | Communicate with operating systems |
| Fixed-size inline arrays | Represent native buffers and structures |
| Controlled type reinterpretation | Handle binary representations |
| Atomic operations | Implement thread-safe ownership |
| Native function pointers | Support callbacks and destructors |
| Native symbol exports | Implement runtime entry points |
| Object-only compilation | Build Gale runtime components independently |
| Compilation without the standard library | Break circular dependencies |

Illustrative syntax, not a finalized language design:

```typescript
unsafe {
  const memory = allocate(sizeOf<User>())
  const user = memory.cast<User>()

  user.write({
    id: 42,
    active: true
  })

  free(memory)
}
```

### The important design constraint

Ordinary Gale developers should never have to think about any of this:

```typescript
const users = new Map<string, User>()
users.set("austin", user)
```

That remains the normal experience. Systems capabilities live behind explicit unsafe boundaries and safe abstractions. They must be available to ordinary package authors, not exclusively to the standard library. Keep existing safety checks in safe code. Test that invalid uses are rejected and that both backends agree on memory layout, calling conventions and ownership.

**Exit condition:** A developer can implement a custom allocator, a binary data structure and a native library binding in Gale without adding a Rust or C adapter.

## Phase 3 — Bootstrap the Gale runtime

**Goal:** Make Gale capable of running without the Rust runtime.

This is the hardest and most consequential phase. Currently, `toolchain/driver/build.rs` builds `libglrs_runtime.a`, `toolchain/driver/src/lib.rs` embeds and extracts it, and `toolchain/runtime.rs` links it into every generated executable. Replace the implementation with Gale.

### Proposed runtime structure

```text
runtime/
├── entry.gl
├── panic.gl
├── memory.gl
├── allocator.gl
├── ownership.gl
├── object.gl
├── array.gl
├── string.gl
├── formatting.gl
└── platform/
    ├── darwin.gl
    └── linux.gl
```

### Solve the chicken-and-egg problem

How do you implement strings in Gale if Gale needs strings to run? Establish a small foundation that does not depend on strings, dynamic arrays or automatic allocation.

```text
Machine instructions
        ↓
Scalars and raw memory
        ↓
Allocation
        ↓
Object ownership
        ↓
Strings and arrays
        ↓
Everything else
```

The compiler must be able to compile that foundation without automatically requiring the functionality being implemented. First emit a standalone object with a native entry point, write a fixed byte sequence through a minimal platform binding and exit. Link it without the Rust runtime. This should work from a clean compiler build without requiring an already-installed Gale compiler.

### Migration order

1. Minimal program entry and exit.
2. Panic and failure handling, including failures before allocation works.
3. Memory allocation and release.
4. Reference counting.
5. Object construction and destruction.
6. Copy-on-write arrays.
7. Strings and byte buffers.
8. Parsing and formatting.
9. Closure ownership.
10. Runtime initialization and shutdown.

Keep the existing object layouts initially. Both code generators already depend on them, so redesigning them simultaneously would introduce unnecessary risk. Keep allocation, reallocation and release on the same allocator. Preserve immutable literals, copy and drop callbacks, checked bounds and thread-safe ownership.

The compiler should still optimize reference counting, bounds checks and common array operations into efficient machine instructions. Keep the implementation of the underlying operations in Gale.

**Exit condition:** A Gale program using strings, arrays, maps, closures and error handling runs without linking any Rust runtime code.

## Phase 4 — Build the platform layer

**Goal:** Let Gale communicate directly with the operating system.

```text
std/
└── sys/
    ├── darwin/
    │   ├── memory.gl
    │   ├── files.gl
    │   ├── processes.gl
    │   ├── sockets.gl
    │   ├── signals.gl
    │   └── threads.gl
    ├── linux/
    └── common/
```

This layer owns:

- Native system declarations
- Platform-specific constants
- Native structure layouts
- Operating-system error translation
- Resource acquisition and cleanup

Share the minimal bindings required by Phase 3 with this layer. The runtime foundation must not import higher-level standard library features that depend on it.

For example, Gale could declare an operating-system function directly:

```typescript
extern "C" {
  function close(fd: i32): i32
}
```

That is compatible with our goal. `extern "C"` is a calling convention, not a requirement to write C.

### What we're not doing

We should not rewrite macOS's system libraries or bypass supported operating-system interfaces simply to remove the letter C from our source tree. We want independence from handwritten foreign implementations of Gale functionality, not independence from the operating system.

Start with Apple silicon macOS while preserving existing LLVM-supported targets during migration. Do not remove the fallback for a supported target until its replacement passes the same checks.

**Exit condition:** Gale can open a file, allocate memory, create a socket and start a system thread without a Rust intermediary.

## Phase 5 — Rewrite the standard library

**Goal:** Replace every remaining wrapper around the Rust runtime with an actual Gale implementation.

Organize the library into four conceptual layers:

```text
std/
├── core/
│   ├── memory
│   ├── bits
│   ├── atomic
│   ├── numeric
│   └── types
│
├── alloc/
│   ├── allocator
│   ├── string
│   ├── array
│   ├── map
│   ├── set
│   ├── pool
│   └── buffer
│
├── sys/
│   ├── darwin
│   └── linux
│
└── Public modules
    ├── bytes
    ├── utf8
    ├── json
    ├── math
    ├── io
    ├── fs
    ├── path
    ├── time
    ├── process
    ├── command
    ├── terminal
    ├── net
    ├── http
    ├── task
    └── shared
```

These are internal architectural boundaries. Build on the runtime foundations rather than duplicating them. The developer-facing experience should remain straightforward:

```typescript
import { readFile } from "std/io"
import { parse } from "std/json"
import { send } from "std/http"
```

### Migration priorities

| Order | Module | Estimated difficulty |
|---|---|---|
| 1 | JSON | Medium |
| 2 | Bytes and UTF-8 | Low |
| 3 | String algorithms | Medium |
| 4 | Numeric parsing and formatting | High |
| 5 | Time and environment | Low |
| 6 | Filesystem and I/O | Medium |
| 7 | Terminal | Medium |
| 8 | Process execution | High |
| 9 | TCP networking | Medium |
| 10 | Concurrency | High |
| 11 | HTTP | High |

This is the overall priority order, not a second implementation of Phase 1. Concurrency and HTTP have dedicated milestones below. Implement only capabilities demanded by actual applications. We don't need to recreate every other language's standard library before shipping.

Keep product behavior out of the standard library. For example, Gale owns terminal input, restoration and safe output. Wisp owns the Composer, the permission decision, the provider picker, session policy and transcript formatting.

**Exit condition:** Every public standard library module has its implementation in Gale, with remaining external dependencies explicitly identified. The concurrency and HTTP portions close with Phases 6 and 7.

## Phase 6 — Native concurrency

**Goal:** Implement Gale's concurrency semantics in Gale itself.

Today, Rust provides the implementation behind:

- `spawn`
- `Channel<T>`
- `Mutex<T>`
- `CancellationToken`
- Task joining

Retain the existing developer experience:

```typescript
const messages = new Channel<string>()

spawn(() => {
  messages.send("Hello")
})

print(messages.receive())
```

Underneath, Gale should implement:

```text
Gale tasks
    ↓
Gale channels and synchronization
    ↓
Gale atomic operations
    ↓
Operating-system threads
```

Start with the current thread-per-task behavior. Don't introduce a custom scheduler, work stealing, fibers or an async runtime until measurements justify them.

Preserve closure lifetimes, exactly-once cleanup of unread channel values, mutual exclusion, cancellation of blocking work and joining of nested tasks during shutdown. Test the failure paths under contention, not just a successful message exchange.

**Exit condition:** Wisp's concurrent Composer, rendering, cancellation and command execution work entirely through Gale implementations and supported OS services.

## Phase 7 — Native networking and HTTP

**Goal:** Remove the dependency on libcurl.

HTTP deserves its own milestone. Build in layers:

```text
std/http
    ↓
HTTP parsing and serialization
    ↓
Streams and buffered I/O
    ↓
TLS integration
    ↓
std/net
    ↓
Operating-system sockets
```

Prioritize:

- Streaming requests and responses
- Incremental parsing
- Connection reuse
- Deadlines
- Cancellation
- Bounded memory
- Correct certificate and hostname verification

Do not implement our own cryptography. Use trusted platform TLS facilities or a vetted external TLS implementation behind a narrow interface. Keep libcurl until the replacement preserves the existing security and failure behavior. Never retry a potentially completed POST blindly.

Wisp currently buffers a provider response before processing it. Native streaming could improve perceived responsiveness and reduce peak memory. Measure time to first useful output, peak memory and cancellation latency. Preserve the rule that partial or malformed tool calls must never execute.

**Exit condition:** Wisp can communicate with its supported providers without the Rust HTTP runtime or libcurl, while preserving HTTPS security, provider neutrality and cancellation behavior.

## Phase 8 — Delete the Rust runtime

**Goal:** Make the Gale runtime the only runtime required by generated applications.

Once all replacements pass their gates, remove:

```text
runtime/Cargo.toml
runtime/Cargo.lock
runtime/lib.rs
runtime/values.rs
runtime/fs.rs
runtime/command.rs
runtime/http.rs
runtime/net.rs
runtime/task.rs
runtime/terminal.rs
```

Replace the current Rust runtime packaging mechanism with a Gale-built runtime compiled for the appropriate target. Keep the compiler and its runtime matched. Do not silently pick up a stale runtime from a previous build or a shared cache.

The remaining Rust code should be responsible for compiler and development tooling:

```text
toolchain/
├── syntax/
├── check/
├── native/
├── llvm/               # Optional
├── galec/
└── language-server/
```

The ordinary developer workflow remains unchanged:

```sh
glc init hello
cd hello

glc check
glc test
glc build --release
glc run
```

No Rust installation required for application developers. No Rust runtime embedded in their applications.

**Exit condition:** From a clean checkout with the Rust runtime physically absent and no cached archive, build the compiler, run the entire Gale test suite, build Wisp and run its integration tests. Verify the resulting binaries' link inputs. Dynamic-library listings alone cannot prove that a static archive is absent.

## Phase 9 — Use Gale to build its own ecosystem

**Goal:** Once the language supports its own foundations, use it to build the surrounding tools.

| Project | Purpose |
|---|---|
| Wisp | Real-world application and performance benchmark |
| `glc` | Project and build management |
| `glc fmt` | Source formatting |
| `glc doc` | Documentation generation |
| `glc test` | Native test orchestration |
| `glc bench` | Benchmarking |
| `glc install` | Executable installation |
| Gale language server | Editor tooling |

Port existing tools without breaking their CLI contracts, project discovery, offline use or installation workflow. Add new tools only where there is a demonstrated need. A package registry is not a prerequisite.

**Exit condition:** The project manager and development tools can be built and run as Gale programs, leaving Rust confined to the compiler. Rewriting the compiler itself in Gale — **self-hosting** — is a separate, optional decision. We don't need it to achieve this objective.

## Proposed execution sequence

```text
Phase 0    Baselines and contracts
              │
              ├── Phase 1    Pure Gale JSON
              │
              └── Phase 2    Systems capabilities
                                │
                                ▼
                   Phase 3    Gale runtime
                                │
                                ▼
                   Phase 4    Platform layer
                                │
                 ┌──────────────┼──────────────┐
                 ▼              ▼              ▼
              Phase 5        Phase 6        Phase 7
              Standard       Native         Native
              library        concurrency    HTTP
                 │              │              │
                 └──────────────┼──────────────┘
                                ▼
                   Phase 8    Delete Rust runtime
                                │
                                ▼
                   Phase 9    Gale ecosystem
```

Phase 1 can start alongside Phase 2 and feeds into Phase 5. Bring forward just enough platform binding work for the Phase 3 bootstrap. After Phase 4, develop independent library, concurrency and HTTP work in parallel, integrating networking and cancellation as their prerequisites become available. Do not retire the Rust runtime until every dependent path has migrated.

## How we prevent regressions

Every migrated component must pass the same quality gates before replacing its predecessor:

- Native and LLVM behavioral parity on supported targets.
- Existing language and application tests passing.
- Zero tracked allocation leaks, with the leak report present. The counter does not cover every host allocation or measure peak resident memory.
- Memory safety and error-path checks, including invalid input, partial I/O, cancellation and resource cleanup.
- No unexpected external dependencies. A program using only terminal detection must not pull in networking, JSON or application code.
- Measured startup, throughput, binary size and peak memory against the Phase 0 baseline.
- Wisp integration tests, including terminal restoration, approvals, provider behavior, cancellation, queueing, steering and session recovery.

Keep the existing Rust implementation as the behavioral reference until its replacement is proven. Compare implementations on the same fixtures. If behavior differs, determine whether the contract or the implementation is wrong before switching. Retain the last working compiler/runtime pair rather than disabling a safeguard to pass a test.

Review the measurements at each phase boundary. Remove temporary adapters once their consumers have migrated. A smaller binary is not a win if the application gets slower, drops output, leaks memory or leaves the terminal unusable.

## What to start with

Three deliverables:

1. **A complete runtime dependency inventory** with measurable removal criteria.
2. **A pure Gale JSON implementation** to demonstrate immediate practical value.
3. **A minimal runtime-independent executable** that starts, writes `Hello, Gale!` and exits without linking the Rust runtime.

The third deliverable proves the architecture before we invest in rewriting thousands of lines of library code.

## Guiding rule

> Whenever implementing a Gale standard library feature requires writing Rust, first determine what general-purpose language capability is missing. Add that capability to Gale, then implement the feature in Gale.

The standard library becomes not just a collection of useful functions, but the primary driver of the language's evolution.
