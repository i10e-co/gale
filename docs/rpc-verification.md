# RPC verification and loopback baselines

Run from the repository root with Python 3.10+ (standard library only),
loopback sockets enabled, and a matching `galec` and `glc` in the same
folder. Rebuild after changes to the runtime or standard library: the
compiler embeds them. The commands below use existing tools and cached
Cargo dependencies. See the [platform prerequisites](../README.md).

```sh
# Apple silicon macOS, no LLVM required
cargo build --locked --offline -p galec --bins --no-default-features
python3 tests/rpc.py target/debug/galec --backend native

# Linux or Apple silicon macOS with LLVM 23.1
# Set LLVM_SYS_231_PREFIX to the existing LLVM prefix, e.g. on Linux:
# export LLVM_SYS_231_PREFIX=$(llvm-config-23 --prefix)
cargo build --locked --offline -p galec --bins --features llvm
python3 tests/rpc.py target/debug/galec --backend llvm
```

[The runner](../tests/rpc.py) checks the wrong-output compiler diagnostic,
then runs the socket, server, asset and RPC fixtures and job model and
router tests. Each fixture must exit within 30 seconds, match its expected
stdout and report zero live allocations via `GALE_LEAKCHECK=1`. The runner
also builds the two example servers in temporary directories and probes
HTTP over IPv4 loopback. It checks OpenAPI paths, validation, auth and
concurrent writes, embeds a tiny dashboard stub, and checks job isolation,
stream reconnect, stale decisions and cancellation. The long-running servers
are terminated after testing, not checked for leaks at exit. This is not a
browser test. Run `python3 tests/assets.py target/debug/galec` separately for
binary embedding and symlink cases on the platform's default backend.

CI runs the correctness suite with the existing compiler builds in the
[Apple silicon style job](../.github/workflows/ci.yml) and
[Linux LLVM gate](../tests/linux-llvm.sh). No timing threshold is enforced.

## Measuring end-to-end latency

```sh
python3 tests/rpc.py target/debug/galec --backend native --benchmark
python3 tests/rpc.py target/debug/galec --backend llvm --benchmark
```

`--benchmark` builds Gale programs with `--release` even when using a debug
compiler. It runs the checks and starts a fresh notes process with one
128-character ASCII note. Each endpoint gets 100 untimed warm-up reads and
1,000 timed reads, one at a time, each on a fresh TCP connection. The RPC
request posts `{"id": 1}`; REST sends an empty GET. Both use bearer auth
and verify the full JSON response. Throughput uses elapsed wall time for
the batch. p50 and p95 measure individual requests with `perf_counter_ns`,
including Python's HTTP and JSON handling and validation but excluding
compilation, startup and seeding. This measures a local client and server,
not isolated codec speed or maximum server capacity. Repeat several times
on the same idle host with the same Python version for comparisons.

### Local reference

Apple M4 Pro, macOS 26.2 arm64, Python 3.15.3, LLVM 23.1.8. One run per
backend, both with `codec<T>()` in the notes example. These are not Linux
measurements.

| Backend | Endpoint | requests/s | p50 (µs) | p95 (µs) |
| --- | --- | ---: | ---: | ---: |
| native | POST /rpc/notes.read | 6525 | 150.1 | 175.3 |
| native | GET /v1/notes/1 | 6494 | 150.2 | 184.8 |
| llvm | POST /rpc/notes.read | 6420 | 153.6 | 177.8 |
| llvm | GET /v1/notes/1 | 6426 | 152.1 | 181.5 |
