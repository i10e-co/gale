# Inspecting a failed request

Use an explicit executable or the directory containing a trusted `gale.toml`. These commands execute code. A standalone `--` ends tool options; everything after the executable, or after `--` in project mode, goes to the program without a shell. Capture files live in the working directory or selected project root. Run subsequent commands there.

```sh
glc build tests/trace/orders.gl -o orders
glc trace run --json -- ./orders
glc trace run --project . --timeout 60 -- --port 8080
```

Standard output carries JSON lines. Child output goes to standard error; it is **not redacted** and is not parsed as telemetry. Read the session ID from the start record before waiting. The end record distinguishes a nonzero `exitCode` from a tool error. A timeout stops recording, not the child. In another terminal, replace SESSION and TRACE with the returned IDs:

```sh
glc trace status SESSION
glc trace list SESSION --failed
glc trace show SESSION TRACE
glc trace logs SESSION --trace TRACE --code inventory.missing
glc trace metrics SESSION TRACE
glc trace follow SESSION --limit 50
glc trace stop SESSION
```

The orders fixture uses a real loopback RPC, an inventory operation in the handler process and a child task. Match the log's span to the failed stock span, not just the trace ID. The diagnostic names the source file and line. Do not assume the source checkout matches an arbitrary executable. Duration is monotonic nanoseconds. `timeUnixMs` and `receivedMs` are separate UTC epoch milliseconds; use parent IDs rather than wall clocks for causality. A missing parent, loss, or an unfinished session marks the trace incomplete. The store cannot detect signals that never reached it.

## Read-only API

Send one object to `glc api` or call `glc::observations::execute` in Rust. No API request can start a process, stop a capture, write a file or open a socket. Ask `capabilities` for parameter schemas. File access requires the local user and a private capture under the current project. Never treat an ID as an authorization token.

```json
{"apiVersion":1,"id":"q","operation":"traces.list","params":{"session":"0123456789abcdef0123456789abcdef","failed":true,"limit":20}}
```

- `sessions.get` returns the bounded session with lifecycle and events. `traces.list` returns `items` and a nullable cursor. `traces.get` also requires `trace` and returns a summary and events.
- `logs.query`, `metrics.query`, `logs.follow` and `events.follow` return `events`, `cursor`, `gap` (cumulative recorder drops) and `end`. Metrics are samples, not precomputed rates. Use `sinceMs` and `untilMs` for inclusive receive-time bounds. Other filters are `service`, `trace`, `failed`, `minDurationNs` and `code`.
- Pages default to 100, range 1–200. Pass the cursor back with identical filters and limit. Follow pages may be empty while recording; wait at least 250 ms before polling. Other pages are snapshot-bound. Restart on `stale_cursor`. The CLI streams checkpoints and explicit end or gap records. Interrupting a follower does not stop the producer.

## Recording policy

Use `std/telemetry.extract` and `inject` on header arrays only across trusted boundaries. Copy the RPC client before adding headers. Never forward baggage by default. Pass context by value to a task; cancellation and authorization are separate. Use stable service, operation, metric and diagnostic labels, never user data, path parameters, secrets, bodies or SQL. Syntax checks cannot tell a credential from a legitimate label. An unsampled span emits no events. `finish` emits a correlated log for a diagnostic; log once at the handling boundary.

`std/log` keeps recovery and reporting separate. Catch the original typed value, choose a stable code with `diagnostic`, add cause codes with `wrap`, and return only a declared public RPC fault. Child loggers copy correlation fields. `emit` skips the field builder below the level threshold. In the first 16 fields, the first accepted value for a key wins. Counts, attempts, status and durationMs become decimal strings, retryable stays boolean and method is restricted to common HTTP verbs. `omitted` counts everything not kept. Up to eight cause codes are retained. The default synchronous sink writes JSON lines to stderr. Choose `terminalLogger` for readable output or `memoryLogger` for up to 4096 records. Check the return value rather than logging a sink failure recursively. No queue needs draining; a custom sink must enforce its own deadline.

Capture uses a nonblocking local datagram channel. A rejected send returns false to the application. At most 4096 signals of at most 2048 bytes each are accepted. Excess or invalid received signals increment `dropped`. Atomic snapshots under `.gale/traces` may lag by 250 ms. After a crash the recorder lease expires; live queries return the last snapshot as interrupted. Keep files private (0600) and never share project write access with untrusted users. Preview rotation with `glc trace prune --keep 32 --days 7`. Append `--apply` to delete completed records beyond either limit; active sessions and exports outside the store are unaffected. There is no automatic deletion.

## Viewer and explicit export

```sh
glc dev --traces
glc trace view SESSION
glc trace export SESSION --out run.galetrace
glc trace open run.galetrace --view
glc trace export SESSION --otlp 127.0.0.1:14318 --policy labels-only
```

The viewer serves one session on a random loopback port. Keep the full link private; its fragment contains a bearer token. Open the original link again after reload. No external scripts, collector or network connection are needed to reopen a file. Omit `--view` for JSON. Refusing to replace an existing file or to read a world-readable file is intentional.

OTLP uses HTTP JSON to a numeric loopback address only, after capture. It sends batches of up to 64 records without retries. A collector failure does not affect the recorded program. Signals carry service names; metric labels omit trace IDs, which instead accompany exemplars. Counters are nonnegative delta increments, gauges are point readings, histograms are single-sample deltas, all dimensionless. For a local ingestion test use `OTELCOL=/path/to/otelcol python3 tests/test_trace.py` with port 14318 free. Do not expose an unauthenticated collector to the network.

## Correlation, failure handling and migration

- Keep `throws` and host error values in scope for recovery. Convert a caught `IoError` to `diagnostic("io.read", file, line)` rather than copying its message. For optional lookups, distinguish a legitimate absence from a failure first. For legacy `Decoded<T>`, inspect `error`, not `value`; migrate to `validate` for safe issue codes. Translate only at the handling boundary. `wrap` retains the innermost eight cause codes. The optional stack ID is a lookup key, not a stack dump. A compile-time `gale.compiler.error` is not a runtime fault.
- `std/rpc` now returns a generic bad-input message instead of exposing arbitrary decoder prose. Declare a route's allowed public fault codes, statuses and messages. Do not send internal diagnostics back to the caller. Keep the original RPC token and deadline. `stopReason` classifies cancellation, disconnect and expiry without acting on them. Bind `spanLogger` to a scope for non-failure logs; `finish` already emits the diagnostic log. `gale/inspect` in the editor accepts the same v1 envelope for `diagnostics.explain`, `logs.query` and `logs.follow`; follow one page at a time and stop polling to cancel.
- Use `capturing()` before doing local-only work. `begin` by itself still allocates propagation IDs. `memoryRoot` uses a bounded `memoryLogger` instead of a capture. `spawnSpan` takes its parent by value, inherits the provider and sampling decision, and passes a fresh child into the callback. This is opt-in: ordinary `spawn` has no ambient trace state. `observe` wraps a storage operation and returns its original result; use only a static name and a side-effect-free classifier. Pass `traceparent` as separate trusted metadata for `resume`, never in a durable journal payload. A retry or resumption starts a new root with a link, not a fabricated parent. No service can authorize work with a trace ID.
- `glc trace run --cwd DIR --policy labels-only --timeout 60 -- EXE` changes the child's directory only. The recorder stays in the invoking directory. Project mode uses the project for both. Add `--source OWNER/REPO@FULL_SHA` for a known build. This is an explicit operator assertion, not repository discovery. The viewer links only to that pinned GitHub revision. With no pin, only relative locations appear. Never guess a binary's revision from the recording directory.
- Local metrics accept up to 128 distinct service/name pairs per session and one kind per pair. `metrics.query` returns a page of samples and `series` over the **entire** filtered window. Count is numeric; sum, min, max and last are exact decimal strings. Use `--since-ms`, `--until-ms` and `--min-duration-ns` for bounds. For dashboards, use the last gauge, sum of counter deltas or histogram distribution, not a sum of gauge readings. The export maps service name/version, span role, status, exception type, source, parent and links, log severity and cause codes. Only numeric loopback targets are accepted; for remote TLS and credentials configure the local Collector, not the recorder. Exports have a 10 s overall deadline with at most 2 s per socket wait. A partial-success reply is an error, not an invitation to retry the whole batch automatically.

## Measurements and operating limits

Apple silicon, macOS, release builds. `python3 bench/telemetry/run.py --collector 127.0.0.1:14318` with Collector 0.167.0 using `tests/trace/collector.yaml`. One warm-up then five bursts of 512 single-span operations. Size uses the normal compiler. An isolated instrumented runtime counts Gale allocations and reallocations; subtract the common 0.016 allocations/op for the timing array. Rates exclude startup, shutdown and exporter work. Clock resolution makes the two shortest timings noisy; do not interpret their ordering. Export time is the median separate CLI call for 512 spans.

| Backend / mode | Bytes | Added allocations/op | Ops/s | p99 µs | Export ms |
|---|---:|---:|---:|---:|---:|
| LLVM plain | 52104 | 0 | 65641026 | 1 | — |
| LLVM disabled guard | 69672 | 0 | 58181818 | 1 | — |
| LLVM local | 69672 | 29 | 55806 | 24 | — |
| LLVM local + export | 69672 | 29 | 53225 | 32 | 74.9 |
| Gust plain | 73064 | 0 | 50196078 | 1 | — |
| Gust disabled guard | 97528 | 0 | 60952381 | 1 | — |
| Gust local | 97528 | 29 | 52406 | 27 | — |
| Gust local + export | 97528 | 29 | 49169 | 45 | 75.3 |

No sends were rejected in these measured bursts after switching to readiness notification. This is not a lossless transport. Proposed review thresholds on this host: no new allocations when guarded off, no more than 32 per recorded operation, p99 below 60 µs, at least 40k operations/s and no loss at the measured burst size. Keep hooks opt-in pending review. The capture channel is local to a trusted launched process; Gale applications close it on exec. Do not run untrusted executables or shell wrappers that forward inherited descriptors. The store strips arbitrary message text, stack IDs and event fields; `labels-only` preserves the request label, span, cause codes and source.

If the list is empty, check the working directory, sampling flag and `finish` result. Inspect `dropped` for invalid labels, conflicting metric kinds or capacity exhaustion. A failed local write returns `capture_failed`; inspect the last atomic snapshot and free space before retrying. `unauthorized` can also mean overly broad permissions. `glc trace stop` stops accepting data at the next drain boundary, not a debugger pause. An OS-level blocked filesystem cannot be given a hard flush guarantee. There is no background exporter, attachment, execution control or replay.
