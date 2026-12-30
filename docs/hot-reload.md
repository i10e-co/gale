# Native hot reload with `glc dev`

Run `glc dev` in a **trusted** application project. It uses the same manifest
and local dependencies as `glc run`. Use `--manifest-path path/to/gale.toml`,
`--backend llvm|gust`, and `--` before application arguments. No release
build, public reload endpoint, injected client or additional runtime is needed.
Development uses the system `cc` driver to link loadable images; use the host's
usual development tools even if the installed compiler can otherwise build
standalone. LLVM is the default. Gust targets Apple silicon macOS.

Run `glc dev` **without a filename**. A `[tasks]` entry named `dev` is a
separate command (`glc run dev`); it does not enable hot reload. If you see
``unknown command `dev` ``, check `command -v glc` and `glc --help`. A previous
installation can have the same version number but a different command list.
From the Gale source checkout, `cargo build --locked -p galec --release --bins`
rebuilds the matching pair on Apple silicon. Run `/path/to/gale/target/release/glc dev`
from your application, or use the [source installer](../README.md#build-gale-from-source)
to update the installed pair. Rebuilding alone does not update a copied installation.

For example, `glc init clock` and replace `clock/src/main.gl` with:

```gl
import { print } from "std/io"
import { sleep } from "std/task"

function label(count: int): string { return `tick ${count}` }

export function main(): void {
  print("started")
  let i = 0
  while (true) {
    print(label(i))
    i++
    sleep(500)
  }
}
```

Run `glc dev --manifest-path clock/gale.toml` and edit `tick` to `step`.
You'll see `dev: hot reload pid=...` on stderr. The next call prints `step`
with the counter still increasing; `started` isn't printed again. A type error
prints a diagnostic without stopping the running code. A startup or layout
change prints `dev: restart` and resets the counter. An application that exits
also ends the session. Ctrl-C stops development.

## What changes live

- The compiler supervises a separate, stable application process. Every ~125 ms
  it compares file contents for the resolved source graph, including local
  packages, missing source paths seen by the last check, and package manifests.
  It debounces, rechecks and compiles the whole program, not just one file.
  It skips snapshots changed during a build. Unimported files, frontend output
  and assets aren't watched. Re-run `glc embed` to update a generated module.
- A dev-only stub redirects each reachable user function and lambda through
  one atomically published table. This includes callbacks stored earlier in
  routers, closures, and generic specializations. Active frames finish with
  their old instructions. A nested call can already see the new generation;
  **there is no transaction across an entire request**. Editing the body of
  a running infinite loop doesn't rewind its program counter. Factor repeated
  work into calls. Registration and initialization are not replayed on a hot
  patch: cached route metadata and captured values retain their original data.
- A fresh module is loaded from a private staging directory. Only after every
  expected implementation is resolved does the host publish its table with
  a release store. Both backends use acquire loads. Retired images and tables
  stay alive: even an idle closure, string literal or destructor may refer to
  old code or data. A host is limited to 32 installed generations including
  startup. The next successful build starts a fresh host, reclaiming them.
- The compatibility check compares resolved type identities, field and union
  order, function signatures and throw types, closure owners, capture names,
  types and order, and the ordered set of reachable concrete dispatch slots.
  It also compares startup text outside lambdas and top-level constants.
  Conservative restarts are intentional: reordering code, changing imports,
  editing `main`, adding a helper or changing captures can trigger one. Calls
  using `staticWord` require a restart. Lambda identities are positional: do
  not rearrange same-shaped callbacks expecting a semantic migration.
- Incompatible changes start a new process and load the checked candidate
  **before** retiring the old host. The replacement runs `main` only after
  the old host exits, releasing its sockets. This resets memory, closes
  connections and interrupts jobs; it is not graceful production deployment.
  The new app can still fail at startup, e.g. on a new invalid configuration.
  Compilation and link failures do not publish a patch. There is no recovery
  from application panics, broken unsafe FFI contracts or memory corruption.
- `glc run`, `glc build` and release executables do not use this path. They
  don't carry a watcher, dispatch table, loader thread or development host.

Run `python3 tests/dev.py target/debug/glc --backend native` or `--backend llvm`
from the repository root. The test edits an external local dependency, checks
PID and a monotonic counter across edits and failure recovery, changes a saved
closure, verifies a layout restart and updates an authenticated CRUD handler
while requests continue reading its existing database.
