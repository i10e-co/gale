<h1>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/web/horizontal-sky-transparent.svg">
  <img src="brand/web/horizontal-blue-transparent.svg" width="320" height="100" alt="Gale">
</picture>
</h1>

**Simple by design. Fast by nature.**

A modern programming language that compiles directly to native machine code. Designed for humans to read and AI to write.

**Developer preview.** Gale is statically typed and runs on macOS, Linux, and Windows via WSL. Language features, library APIs and tooling may change.

```gale
import { print } from "std/io"

export function main(): void {
  print("Hello, Gale!")
}
```

[Learn Gale](https://gale.i10e.co/docs/) · [Documentation source](docs/handbook.md) · [Roadmap](ROADMAP.md) · [Compiler and backends](toolchain/) · [External functions and intrinsics](interop/) · [Brand kit](brand/)

## Install Gale

Install the latest [release](https://github.com/i10e-co/gale/releases) with:

```sh
curl -fsSL https://gale.i10e.co/install.sh | sh
```

If you saved the release's `install.sh`, run this from your downloads folder instead. It also works offline if you keep the release archives next to the script.

```sh
bash install.sh
```

Open a new terminal and try it:

```sh
glc init hello
cd hello
glc run -- Ada                 # Hello, Ada!
```

The installer chooses the Mac or Linux download for Intel/AMD or Arm (64-bit), verifies its checksum and runs a test project before switching `~/.local/bin/glc`. Run the latest release's installer again to update. It won't replace an unrelated command. Pass `--no-modify-path` to leave shell startup files alone, `--prefix DIR` to install under `DIR/bin`, or `--name glc-dev` to choose another command. For a piped install, pass options after `bash -s --`.

The release targets macOS 11 or later and recent Linux distributions such as Ubuntu 22.04 or later and Debian 12 or later. For HTTPS, Gale uses the system’s security libraries when available. On minimal Linux systems it includes a copy in your program instead. Update Gale and rebuild those programs to pick up security fixes. Windows programs run inside WSL, not as native `.exe` files. Alpine Linux isn't supported.

| Document | For whom |
|---|---|
| [docs/handbook.md](docs/handbook.md) | People who write Gale programs. [docs/handbook.html](docs/handbook.html) is the same guide as a page with chapters and search. See [website development and GitHub Pages](docs/site/) |
| [docs/rpc.md](docs/rpc.md) | Native HTTP, typed RPC, REST, SSE, generated clients and embedded web apps |
| [docs/pty.md](docs/pty.md) | Native Unix child terminals, job control, task I/O and reattachment |
| [docs/std.md](docs/std.md) | The standard library reference |
| [docs/stdlib-architecture.md](docs/stdlib-architecture.md) | Standard library boundaries, comparisons and migration rules |
| [docs/internals.md](docs/internals.md) | People who change the compiler |
| [docs/design.md](docs/design.md) | The design goals and decisions |
| [docs/examples/](docs/examples/) | One program for each feature |

## Status

`std/terminal` adds real Unix process terminals with binary I/O, cancellation, resize, job control and shared lifetime. See the [API, platform requirements and migration guide](docs/pty.md). Use `std/process` to run child processes without a terminal.

The compiler works from source to a native executable. It finds errors in types, null safety, `match` coverage, `throws` signatures and `inout` use. Then it generates machine code. Every program in `docs/examples/` and `tests/run/` runs.

The compiler has two back ends. A back end is the part that turns the checked program into machine code:

- **LLVM** (`llvm`) is the default on every supported host. It generates native machine code through LLVM.
- **Gust** (`gust`, formerly `native`) is Gale’s own optimizer and ARM64 code generator for Apple silicon macOS. The `native` spelling still works.

Both produce native executables. On Apple silicon, compare them with `glc run --backend llvm` and `glc run --backend gust`. See [Benchmarks](#benchmarks) for measurements and the [roadmap](ROADMAP.md) for portability and performance goals.

The [standard library](docs/std.md) covers collections, byte and text conversion, math, files, processes, terminals, tasks, channels, mutexes, TCP, HTTP and JSON.

Editor support works in VS Code and Zed: syntax highlighting, errors as you type (type errors too), completion, hover, go-to-definition and the outline.

Local packages are supported. There is no registry, remote dependency resolver, `async`/`await`, interface dispatch on values or debugger yet.

## Build Gale from source

Standard source builds need stable Rust and LLVM 23.1 development files. On macOS install the Xcode command line tools and `brew install llvm@23`, then `export LLVM_SYS_231_PREFIX="$(brew --prefix llvm@23)"`. On Linux see the prerequisites below. Prebuilt releases include their own LLVM.

The `install.sh` in a **source checkout** is for compiler contributors. It builds the tools locally without changing your shell settings. Run `./install.sh` for a release build, or `./install.sh --dev` for a link to `target/debug/glc`. Rebuild the executable with `cargo build --locked -p glc --bins` in the Gale checkout; the next invocation anywhere uses that build. Rerun `./install.sh` to switch back to a standalone release, or use `--dev --name glc-dev` to keep both. A development link requires the checkout and its debug build to stay in place.

```sh
cd /path/to/gale
./install.sh --dev
cd /path/to/another/project
glc check                          # nearest gale.toml, not the compiler checkout
glc run -- --help
```

### Build and run

Gust requires Apple silicon and macOS developer tools (`as`, `ar`, `ld`, `xcrun` and the SDK). `glc` embeds the Gale standard modules and a matching archive compiled from `runtime/*.gl`. The Gale project manager and Rust driver share one executable. The source installer places it under `libexec/gale/NAME.tools/`; using it requires neither Rust nor Cargo. Applications use system libraries, not a freestanding target. HTTP uses platform TLS on macOS or OpenSSL (`libssl` and `libcrypto`) on Linux. See the [compiler architecture](toolchain/).

```sh
cargo build --locked --release -p glc
export PATH="$PWD/target/release:$PATH"
glc --version
cargo test --locked --workspace
```

Alternatively `cargo install --locked --path toolchain/driver` installs `glc`. For a Gust-only build without LLVM on Apple silicon macOS, use `./install.sh --gust-only` or add `--no-default-features` to the Cargo commands above. In that build Gust is the default. The C interop test needs `cc`.

**Linux:** Install stable Rust, LLVM 23.1 development files, GNU `cc` and binutils, and OpenSSL development files for HTTP. Run `./install.sh` as above. It looks for `llvm-config-23` or `llvm-config` unless `LLVM_SYS_231_PREFIX` is set. For direct Cargo builds, including editor packaging, export `LLVM_SYS_231_PREFIX=$(llvm-config-23 --prefix)`. The installed pair needs the shared LLVM library and system link tools, not Cargo or a Rust installation.

**Making a release:** `python3 tools/dist.py` builds the host archive and writes a local installer, checksums and a handbook with the exact command to `target/dist/`. Run `bash tests/install.sh` to test it without development tools on PATH. This build uses the matching library and linker shipped with Rust 1.100.1 (LLVM 23.1), not a separately installed LLVM. The Mac build uses a checksum-pinned [Zig system import list](https://github.com/ziglang/zig/blob/0.15.2/lib/libc/darwin/libSystem.tbd), not an Apple SDK copied into the download. For Linux, build on Ubuntu 22.04 with `build-essential`, `libssl-dev` and `libzstd-dev`. The kit includes the startup files and static libraries needed by minimal installations. To make one offline folder, put the four archives in `target/dist/` and run `python3 tools/dist.py --combine`. For a hosted release, use `--release-url` with the HTTPS directory that will hold the downloads instead. The [release workflow](.github/workflows/release.yml) tests all four archives before preparing a draft. Its `install.sh` pins the downloads to that tag and contains their checksums. Publish the draft before sharing its command; don't pipe the source checkout's script into a shell.

## Projects with glc

**Migrating from Glrs:** Keep your `.gl` files. Rename `gs.toml` to `gale.toml` in each package and replace `.gs/` with `.gale/` in build paths and `.gitignore`. In scripts, use `glc` instead of `gs` or `glrsc`, and `GLC` and `GALE_*` for environment variables. Rebuild C adapters against `interop/c/gale.h` using the `gale_` symbols.

```sh
glc init hello
cd hello
glc check
glc test
glc run -- Ada                 # Hello, Ada!
glc build --release
.gale/release/hello             # Hello, Gale!
```

`glc init [directory] [--name NAME] [--lib]` creates a manifest, sources and a passing example test. It refuses to overwrite existing files. In an existing checkout you can instead write `gale.toml` by hand. An application needs just `[package]`, `name` and a semantic `version`; the other fields below illustrate options.

```toml
[package]
name = "hello"
version = "0.1.0"
kind = "bin"               # or "lib", default entry src/lib.gl
entry = "src/main.gl"       # relative .gl file inside the package

[dependencies]
words = { path = "../words", version = "^0.1" }

[tasks]
report = "python3 tools/report.py"
```

Create the sibling library with `glc init ../words --lib`. To use it in `hello`, replace `from "./lib"` with `from "pkg/words"` in `src/main.gl`. Dependencies are **local source packages**. The key is the import name; the path is relative to its declaring manifest. A version range checks the local version, never downloads or picks a version. The checker rejects missing entries, incompatible versions and dependency cycles. Source libraries are checked, then compiled as part of their consumers, not installed as binaries.

- Commands discover the nearest `gale.toml` walking upward; use `--manifest-path path/to/gale.toml` after the command to choose explicitly.
- `glc check` checks the entry, its imports and `tests/*.gl`. `glc test` builds each test as a separate program and runs it in the package root. Assertions and nonzero exits fail the suite.
- `glc build` writes `.gale/debug/NAME` or `.gale/release/NAME`; `-o PATH` overrides it. `glc run -- Ada` passes `Ada` to the app, keeps your working directory and returns the app's exit status. Build, run and test support `--release` and `--backend native|llvm`.
- `glc dev` [hot-reloads native functions and closures](docs/hot-reload.md) while keeping compatible application state. Incompatible edits restart the app.
- `glc run report extra` runs the task in the project folder with `extra` as one more argument. A task can be a string like `report = "python3 tools/report.py"` or a list like `report = ["python3", "tools/my report.py"]` for arguments with spaces. Gale splits strings on whitespace, without a shell. Tasks receive the running tool's path in `GLC`. A task starting with `glc` uses that same tool. Only run tasks from projects you trust.
- `glc run` alone starts the app. Use `glc run -- ARGS...` for app arguments or `glc run NAME ARGS...` for a task. Unknown task names are errors. Put Gale options before `--` or the task name; everything after goes to the app or task.
- `glc fmt [--check] [FILE.gl ...]` formats project sources or selected files. `--check` reports differences without writing. `glc doc` generates `.gale/doc/index.html` for exported declarations.
- `glc bench [--iterations N]` builds `benches/*.gl` in release mode and times five runs by default. `glc install [--prefix DIR]` installs a release executable under `DIR/bin` (default `~/.local/bin`) without overwriting an existing command.

Cargo links the Gale project manager in `tools/glc` with the Rust driver through a C ABI. Try `glc test --manifest-path tools/glc/gale.toml` and `glc run --manifest-path tools/glc/gale.toml integration`. `gale-lsp` uses `gale-query` for compiler analysis; keep the pair together or point `GALE_QUERY` at that executable.

## Single files with glc

To run a program:

```sh
glc run docs/examples/01_hello.gl
glc help file
```

After `cargo build`, the executable is `target/debug/glc`. It has these commands:

| Command | What it does |
|---|---|
| `glc run <file> [args]` | Builds the program in a temporary folder and runs it |
| `glc build <file> [-o out]` | Builds an executable next to the source file |
| `glc check <file>` | Prints `ok`, or the errors with source locations |
| `glc parse <file>` | Prints the syntax tree |
| `glc lex <file>` | Prints the tokens |

`build` and `run` take these options:

| Option | What it does |
|---|---|
| `--link-object <path>` | Link a trusted precompiled `.o` file (repeatable); both backends |
| `--release` | Optimizes the code |
| `--backend llvm` or `--backend gust` | LLVM by default; Gust on Apple silicon macOS (`native` is an alias) |
| `--emit-object` | `build` or `check`: native exports from the entry module, no `main` required |
| `--no-runtime` | Native `main` returning `i32`, without the application runtime |
| `--no-std` | Skip the implicit prelude with `--emit-object` or `--no-runtime` |
| `--emit-asm` | With `gust`: keeps the assembly in a `.s` file |
| `--emit-llvm` | With `llvm`: keeps the LLVM IR in a `.ll` file |

Use `cc -O2 -I interop/c -c adapter.c -o adapter.o` and `glc build app.gl --link-object adapter.o` for explicit C interop. Use the `interop/c/gale.h` from the same compiler revision. Only pass trusted objects; they run with the same privileges as your program. `std/json` is portable Gale. Only HTTP needs platform TLS. For a runtime-independent program, try `glc build tests/standalone/hello.gl --no-runtime --no-std -o hello`.

For a guide to `extern "C"`, `extern "intrinsic"` and native data layouts, see [Interoperability](interop/).

A program starts at `export function main(): void` in the file that you give to `glc`. Other files join through `import { name } from "./other"`.

## Editor support (VS Code)

The extension is in `editors/vscode/`. It has two parts. A TextMate grammar colors the code, and it needs no server. A client starts `gale-lsp`, the language server. A language server is a program that gives an editor errors, completion, hover, go-to-definition and the outline.

To install the extension, build the package and install it. You need Node.js 20 or later.

```sh
cd editors/vscode
npm install
npm run package
code --install-extension gale-0.1.0.vsix
```

The package includes `gale-lsp` and its matching compiler query executable `gale-query` for your platform.

To work on the extension itself, open this repository in VS Code and press F5. The "Run Gale extension" configuration builds `gale-lsp` and the extension, then opens a second VS Code window with the extension loaded.

The extension looks for `gale-lsp` in this order:

1. The `gale.server.path` entry in the VS Code configuration.
2. `target/debug/gale-lsp` and `target/release/gale-lsp` in the open folder.
3. The `server/` folder inside the extension.
4. `gale-lsp` on your `PATH`.

If you change the server or its compiler queries, run `cargo build -p language-server`, then run the command "Gale: Restart Language Server".

## Editor support (Zed)

The Zed extension is in `editors/zed/`. Zed colors code with a Tree-sitter grammar (a parser that editors run as you type). The grammar is in `editors/tree-sitter/`. The extension also starts `gale-lsp` for errors, completion, hover and go-to-definition.

To install the extension, do these steps. You need Node.js 20 or later.

1. For development, install Rust through rustup and run `rustup target add wasm32-wasip1 wasm32-wasip2`.
2. Run `editors/zed/setup.sh`.
3. In Zed, open the command palette and run "zed: install dev extension".
4. Select the `editors/zed` folder.

Zed loads a grammar only from a git commit. For this reason, `setup.sh` copies the grammar into a local git repository at `target/zed-grammar`. It then writes the path and the commit into `editors/zed/extension.toml`. If you change the grammar, run `setup.sh` again, then run "zed: rebuild dev extension" in Zed.

The extension looks for `gale-lsp` in this order:

1. The `lsp.gale-lsp.binary.path` entry in the Zed configuration.
2. `gale-lsp` on your `PATH`. To put it there, run `cargo install --path toolchain/language-server`.
3. A cached matching pair, downloaded automatically from the GitHub release for the extension version on macOS and Linux (ARM64 and x86-64). No Rust installation is needed to run the packaged server. Before that release is published, run `cargo build -p language-server` and configure the absolute path to `target/debug/gale-lsp` in Zed.

`gale-lsp` is a Gale program with a separate `gale-query` compiler helper. If you build the server by hand, keep both files together.

The Tree-sitter grammar does not track new lines. For this reason, it reads `f` followed by `(x)` on the next line as one call, but the compiler reads two statements. Only the colors can be wrong in this case. The errors come from the compiler.

To test the grammar, run `npm test` in `editors/tree-sitter/`. It runs the parse tests and the color tests, and it parses every example program.

### What the editor features can do today

Errors come from the full type checker. It reads the files that the open file imports, and it uses the text of open editors before the text on disk.

Completion and hover still use a faster, simpler analysis of one file. It gets the type of a value from these sources:

- A type annotation, a literal, or `new T()`
- The return type of a function or method
- A field type or an array element type
- The `kind` tag in a `match` arm

If it cannot find a type, completion after `.` shows nothing. Names imported from other files and from `std/` have no completion or hover yet.

## Layout

```
std/                  the standard library, in Gale. std/io.gl is the module "std/io"
runtime/              Gale runtime and platform bindings
interop/              external calls, compiler intrinsics and the C adapter header
tools/glc/            project CLI, formatter, documentation, tests, benchmarks, installation
tools/lsp/            editor protocol and document management in Gale
toolchain/            the Rust crates
  frontend/syntax/    text to syntax tree: lexer, parser, error messages
  frontend/check/     syntax tree to typed program: names, imports, types, safety rules
  backend/native/     Gust: Gale’s optimizer and ARM64 code generator
  backend/llvm/       typed program to executable, through LLVM
  linker.rs           system linker integration
  driver/             compiler CLI and host runtime bootstrap
  language-server/    compiler queries for incomplete programs, packaging for gale-lsp
editors/
  tree-sitter/        the Tree-sitter grammar that Zed uses
  vscode/             the VS Code extension
  zed/                the Zed extension
bench/                programs that compare the speed of the two back ends, and run.py
tests/
  syntax/accept/      programs that must parse
  syntax/reject/      programs with a syntax error, with the expected error on line 1
  check/reject/       programs with a type error, with the expected error on line 1
  run/                programs that run, with their expected output
docs/
  handbook.md         the guide for people who write Gale (the source)
  handbook.html       the same guide as an interactive page, made by build-handbook.py
  build-handbook.py   turns handbook.md into handbook.html
  std.md              the standard library reference
  internals.md        the guide to the compiler implementation
  design.md           the design goals and decisions
  examples/           one program for each feature
```

## Tests

`cargo test` runs all Rust tests:

- The lexer and the parser
- The type checker, on the examples and on `tests/check/reject/`
- The programs in `tests/run/` and `docs/examples/`, built and run, with their output compared
- The compiler queries and a full editor session over stdio with the actual Gale server

To test the grammars, run `npm test` in `editors/vscode/` and in `editors/tree-sitter/`.

To add a test, create a file in one of the `tests/` folders. In `tests/syntax/reject/` and `tests/check/reject/`, the first line is `// error: ` followed by text from the expected error message.

In `tests/run/`, each `// out: ` line gives one expected line of output. A file whose first line is `// panic: <text>` must stop with that message.

`cargo test --locked --workspace` exercises LLVM and, on Apple silicon macOS, Gust. With `--backend llvm`, `GALE_SANITIZE=address` selects sanitizer linkage for instrumented objects; it does not instrument the prebuilt runtime. At run time, `GALE_LEAKCHECK=1` prints the number of tracked Gale allocations still live at normal exit. A program without leaks prints 0. This is not a count of all host allocations.

### Checks before merging

Gale CI runs `commits`, `style` and `performance` on pushes, pull requests and merge queues. To block merges when a check fails, mark all three as required in the repository's branch rules. Keep the Linux `runtime` check required too.

Write each commit header and pull request title like `fix(std/io): close the file on error`. Use `build`, `chore`, `ci`, `docs`, `feat`, `fix`, `perf`, `refactor`, `revert`, `style` or `test`. The scope is optional. Add `!` before the colon for a breaking change. Start the summary with a lowercase letter or digit. Use single spaces, no final period and at most 100 characters. Leave a blank line before the body. CI checks every new non-merge commit, not just the last one.

From the root of the checkout:

```sh
python3 tools/ci.py commits origin/main  # commits since main, plus patch whitespace
python3 tools/ci.py style               # check without rewriting sources
python3 tools/ci.py performance HEAD    # working tree vs the last commit
```

The Mac checks use Apple silicon, Rust 1.99.1 with rustfmt and Clippy, LLVM 23.1 and Ruff 0.14.14. Clippy warnings fail CI. Fix formatting with `cargo fmt --all`, `cargo fmt --manifest-path editors/zed/Cargo.toml`, `ruff format --line-length 120 FILE.py` or `glc fmt FILE.gl`. The formatter skips intentionally invalid Gale programs and Tree-sitter tests whose comments must line up with the code.

### Local release checks

On an Apple silicon Mac with Xcode command line tools, Node.js, npm and rustup, run the release checks before pushing. Install the Linux VM tools once. For Intel Mac testing, review Apple's Rosetta license when prompted.

```sh
brew install lima qemu lima-additional-guestagents
softwareupdate --install-rosetta
./tools/ci-local.sh
```

To run a subset, name the targets:

```sh
./tools/ci-local.sh macos-arm64 linux-arm64 linux-x64
./tools/ci-local.sh macos-x64
```

The runner copies the current contents of tracked files, including local edits. Stage new files first. Each target builds with Rust 1.100.1, tests online and offline installation from local archives, and runs an editor session with the packaged language server. Logs are in `target/local-ci/`. A missing prerequisite or failed target gives a nonzero exit status after the other targets run.

Linux uses two dedicated Ubuntu 22.04 Lima instances with no host mounts: `gale-ci-aarch64` (Apple virtualization) and `gale-ci-x86_64` (QEMU). The first run downloads the images and provisions the guests. Each gets four CPUs, 5 GiB of RAM and a 30 GiB sparse disk. The runner stops VMs it starts and retains their build caches. Use native GitHub runners for final release validation. The separate Linux LLVM suite and performance checks are not part of this release matrix.

## Benchmarks

The folder `bench/` has 14 programs. Each one stresses a different kind of work: recursion, loops over numbers, arrays, strings, maps, closures and trees. On Apple silicon macOS, to compare the two back ends, build the release compiler, then run the script from the top folder:

```sh
cargo build --release
python3 bench/run.py
```

The script builds each program twice with `--release`, once with each back end. It runs each executable 5 times and takes the median time. If the two outputs differ, it reports the program as failed. At the end, it prints the median of the speedups. A speedup is the `llvm` time divided by the `native` time.

To run some programs only, give their names: `python3 bench/run.py fib sort`. To time one back end only, add `--only gust` or `--only llvm`.

### How CI catches slowdowns

`python3 bench/run.py --compare REV` builds both compilers on one machine. CI uses the pull request's base, the merge queue's base or the tip before a push. For a new branch it starts at the fork from the default branch. Both compilers build the same programs. If a benchmark changes, CI measures both versions. Removing one, failing to build or run, or printing different output fails the check.

For each program and back end, CI times compilation and execution separately. It warms up both versions, then runs seven pairs, alternating which goes first. It checks the median of the candidate time divided by the base time in each pair. If the candidate looks slower than the limit, it measures seven more pairs. If timing varies more than the limit, it collects up to 42 pairs. The log shows this variation as the median absolute deviation (MAD) of the ratios.

A program that takes **more than 5% longer to run** or **more than 10% longer to build** fails the check. A faster result elsewhere cannot offset it. Smaller changes can fall within measurement noise. The historical `bench/runtime-baseline.json` is a separate experiment, not a target time for a different computer.

## License

Gale is licensed under the [MIT License](LICENSE). Third-party components retain their own licenses.
