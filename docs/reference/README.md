# Compiler reference v1

Run `cargo build --release --locked -p glc --bins`. No Gale installation or daemon is required. Set `GALE_REVISION` to the full source commit at build time **only for a clean checkout**. Unpinned builds omit source hyperlinks. Build a new directory, not the live site:

```sh
python3 docs/build-reference.py --test --out target/reference/docs
python3 tests/test_reference.py
```

After changing any public standard library declaration or its comments, rebuild the compiler and regenerate the offline reference for all modules:

```sh
python3 docs/build-reference.py --update-tables --test --out target/reference-refresh
python3 docs/build-handbook.py
```

Use a new output directory each time. Review `docs/reference/handbook.json` and `docs/handbook.html` together. The regular `--test` gate rejects stale tables without rewriting them.

`--test` runs reviewed fixtures in fresh directories, not a security sandbox. Omit it when inspecting an untrusted revision. The `files` and `scalars` programs are executable; signatures and individual import lines are fragments. The handbook retains its own lesson runner. `catalog.json` groups imports by capability and supplies the library guide summaries. All public declarations require prose, including each field. Add substantive `//` comments directly above declarations. A blank line breaks association.

## Local operations

```sh
printf '%s\n' '{"apiVersion":1,"id":"q1","operation":"symbols.get","params":{"module":"std/io","name":"readFile"}}' | glc api
```

One UTF-8 JSON object (maximum 65536 bytes) on stdin, one JSON response on stdout. Exit zero for `result`, nonzero for `error`. Use `check::reference::standard()` and `Snapshot::execute(Request)` in Rust; `Snapshot::respond` implements the wire envelope. All operations exposed on stdin are read-only. Reference queries load embedded modules, not project code. Observation queries read local capture files. `capabilities` lists operation names, parameter schemas, risk and result types. Additional fields are compatible; the major version must match. IDs are strings. A malformed envelope may have null echo fields. A successful extraction includes compiler version, target, nullable revision and snapshot ID. The ID is the SHA-256 of the deterministic Rust-serialized snapshot with its own ID empty, not a digest of rendered pages. Verify the actual file digests in `bundle.json` separately.

- `modules.list` returns path, direct imports and symbol count. `query` is a case-insensitive path substring.
- `symbols.get` takes `name` (exact name or canonical ID) and optional `module`. An ambiguous request returns candidate IDs in error details. `symbols.search` requires all whitespace-separated query terms in the ID, signature or prose, preferring exact names. Results include `parameters` in declaration order, resolved `result`, `throws`, optional intrinsic key, signature, fingerprint and documentation. Null means absent, not inferred. `source` is null for synthesized declarations, otherwise a repository path, zero-based UTF-8 byte range `[start,end)` and one-based line.
- List results contain `items` and a nullable opaque `cursor`. Pass it back with the same query and snapshot. Default limit 50, range 1–200. Order is module path then logical ID within a rank. Pass `snapshotId`, `compilerVersion` or `target` to require a match.
- `docs.check` reports counts and undocumented IDs after compiler validation. `docs.snapshot` returns the whole resolved catalog, with 15 public imports in `modules`, implicit names in `builtins` and the optional `gale/sqlite` adapter in `packages`. The separate bundle check verifies disk inventory, links, anchors and complete prose coverage.
- Failures contain `code`, `message` and `details`. Codes: `invalid_request`, `invalid_params`, `invalid_snapshot`, `version_mismatch`, `unsupported`, `unsupported_target`, `not_found`, `ambiguous`, `stale_cursor`. See `contracts.json` for adapter fixtures.

## Public imports and private source files

`std_modules!` maps public imports to implementation files. The resolver indexes exports by name, so `import { serve } from "std/http"` loads the server without the TLS client. Source links still point to the defining file. Built-ins need no import. `gale/sqlite` ships as a bundled optional package; `std/durable` alone never links SQLite.

`inventory.json` shows possible dependencies across each public surface, not the link requirements of every export. The HTTP client uses Security/CoreFoundation on macOS or OpenSSL on Linux. Only the SQLite adapter uses SQLite.

## Historical module pilot: bytes and UTF-8

`python3 bench/modules/run.py target/release/glc --backend llvm --backend gust` on Apple silicon macOS, release builds, one warm-up then median of three wall-clock measurements. Each build is executed and checked. Times are a local sample, not regression thresholds. Both alternatives load from disk to avoid comparing embedded input with file I/O. `installed` exercises the actual compiler paths. Sizes are bytes; times are milliseconds.

| Consumer | LLVM bytes / ms | Gust bytes / ms |
|---|---:|---:|
| Raw installed | 51720 / 75.42 | 54680 / 75.15 |
| Raw split | 51720 / 75.81 | 54680 / 74.94 |
| Raw combined | 51720 / 72.95 | 54680 / 76.61 |
| Mixed installed | 52216 / 77.22 | 74408 / 77.03 |
| Mixed split | 52216 / 77.24 | 74408 / 77.49 |
| Mixed combined | 52216 / 77.43 | 74408 / 120.69 |
| Shared only | 50968 / 76.76 | 52216 / 75.02 |
| Arguments only | 51720 / 76.15 | 54456 / 74.08 |
| Durable retry | 50824 / 76.76 | 51864 / 74.77 |
| RPC client construction | 51512 / 75.24 | 53608 / 77.17 |

Before: raw → bytes; mixed → bytes and utf8 → bytes. After: both → combined. The mixed program also uses io on both sides. Both preserve byte 255, reject it as a scalar and encode/decode λ in two bytes. No size win, no demonstrated timing win and no need to load text validation for raw callers. The two implementation files now share the `std/text` import. None of these binaries referenced SQLite in dynamic dependencies or undefined symbols.

## Generated codec and client boundary experiments

The same benchmark now also runs these source-level prototypes, with identical release flags and timing method. The prototypes keep installed intrinsic identities untouched and strip the intrinsic declarations from on-disk copies. They are **not** drop-in replacements for compiler derivation.

| Consumer | LLVM bytes / ms | Gust bytes / ms |
|---|---:|---:|
| Generated record, installed JSON and codec | 103400 / 127.29 | 139560 / 179.50 |
| Generated record, separate codec contract | 103400 / 129.44 | 156072 / 185.67 |
| Generated record, private JSON helpers | 103400 / 126.60 | 156072 / 177.46 |
| Cancelled RPC call, existing dependencies | 140552 / 184.78 | 215384 / 180.04 |
| Cancelled RPC call, contract-only core | 140552 / 182.22 | 215528 / 185.11 |

`glc codecs` produced a reader and writer for a record with a required nullable string. Each variant decoded and re-encoded explicit null and rejected an absent field. Before: binding → json ↔ codec. After: binding → contract and format → utf8, or binding with private helpers → utf8. Neither improves size. In particular, `derive.rs` imports public helpers by canonical path, and the source generator emits explicit imports. Removing the public helpers would break existing generated bindings. The helpers and document operations now share `std/json`; a second format has not demonstrated a need for a neutral public contract.

Before: client → rpc → server → net; after: client → core → codec and task. Neither needs rpcDocs. Both issue a typed call using an already cancelled token, assert a cancellation fault and retain the HTTP transport. Removing the server import did not reduce binary size. The three source files now share `std/rpc`. A future core split would need to preserve the identity of `Contract` on both sides, not duplicate it. No SQLite dependency was found in any variant.

## Offline clients and site assembly

`usage.toml` supplies short bodies for Math, Text and built-in strings. `library-usage.toml` associates complete examples with one or more declarations in the remaining modules. List each member as `Owner.name` using the receiver shown in the snapshot. Use a runnable `main` by default. For operations that require a live caller, interactive input or an external service, write a typed function and set `check_only = true`. The API marks these examples with `checkOnly: true`.

`glc doc --test` and the reference builder check those functions without invoking them and run the remaining installed examples in fresh temporary directories with bounded build and execution times. `glc doc --serve` opens an authenticated loopback preview of that compiler's embedded data. Neither action is available through read-only `glc api`. An exact miss may supply up to eight `details.candidates` but never silently selects one. Search falls back to nearby ASCII names only when no textual results match.

`docs/assemble-reference.py` accepts an unpublished staging tree, never a live directory. It checks bundle file digests and matches the embedded compiler revision to the checkout. The beta site serves a single current guide at `/docs/` and its matching reference at `/docs/std/`. The Pages job retains a complete site artifact for 30 days and checks main again under the deployment lock. To verify an artifact, compare the SHA-256 of `site-manifest.json` with the digest in its trusted artifact name and compare each relative file against the manifest before using it. Rollback must be an explicitly reviewed deployment of a previous verified artifact, never a rebuild of moving main.

### Contract and release checks

`operations.json` is generated from the installed compiler's `capabilities`. Each operation has `params`, a `response` JSON Schema, possible errors and a risk. Only read operations run on stdin. Explicit CLI actions (tests, loopback preview, starting/stopping captures and writing exports) are advertised for discovery, not as grants: even a request containing `allowExecution` gets `unauthorized`. Observation errors additionally include `capture_failed` and `already_exists`. `glc check FILE --format json` supplies primary and related byte ranges and suggested edits when known. It never applies them. `diagnostics.explain` takes a stable `code`; unknown private codes are not guessed.

`validation` is a runnable fixture alongside `files` and `scalars`. `tests/reference_drift.py` builds two independent Gust compilers, changes CSS, renames an export, checks that the old example fails and verifies the repaired CLI, editor and hosted data. `tests/install.sh` exercises exact lookup, search, examples, diagnostics and a scoped capture from the offline distribution. Source links use build-time revision pins. The reference reports its build target; no cross-target inference is made.

Public and mirror deployments must consume the **same** `verified-site-REVISION-DIGEST` artifact. Run `python3 docs/verify-site.py STAGING REVISION DIGEST` before switching either host. Use revision and digest from the trusted successful run, not from the download. For rollback select the retained previous successful run explicitly, verify it again and promote without rerendering. Do not bypass the normal main-head guard to publish a stale build. Repository administrators control required checks, environment approvals and private mirror credentials.

`std/log` keeps the diagnostic conversion and sinks together: a separate errors module would add a boundary with no distinct lifetime. The tracing implementation depends on logging, not vice versa. It groups span and metric emission on one context, leaving network export in the host. The editor and compiler share a backend-independent observation crate; this keeps LLVM out of the standalone query binary. The optional TypeScript consumer is generated from RPC wire schemas, not imported into native programs.
