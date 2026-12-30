# Unix process terminals — `std/pty`

Run a program **inside a real terminal**, whether or not the caller is attached
to one. The program can prompt, switch to raw mode, use job control, redraw
on resize and tell that all three standard descriptors are TTYs. Gale owns the
master end. The kernel supplies the line discipline; the child controls the
slave's termios. This is not a terminal emulator, shell parser, sandbox,
remote access service or screen buffer.

| Need | Use |
|---|---|
| Execute a bounded foreground command with no input and capture its result | [`std/command`](std.md#stdcommand) |
| Read keys, change raw mode or restore the **host** terminal | [`std/terminal`](std.md#stdterminal) |
| Exchange bytes with one or many **child** terminals from tasks | `std/pty` |

```gl
import { ptyOptions, spawnPty, PtyError } from "std/pty"
import { print } from "std/io"

export function main(): void throws PtyError {
  let options = ptyOptions("/bin/sh", ["-c", "stty size; exit 7"])
  options.cols = 100
  options.rows = 32
  const child = try spawnPty(options)
  let text = ""
  while (true) {
    const chunk = try child.read(256)
    if (chunk == null) break
    text += chunk
  }
  const status = try child.wait()
  child.close()
  assert(text.trim() == "32 100" && status.code == 7)
  print(text.trim())
}
```

This example collects **known small** output. Drain unbounded producers
incrementally. `wait()` alone does not drain output and may never complete if
the child or driver is blocked flushing it.

## Four runnable examples

Run from this checkout with a matching compiler, e.g.
`target/debug/galec run docs/examples/pty_program.gl --backend native` on
Apple silicon, or use `--backend llvm` with an LLVM-enabled build. In an
application copy an example into the package entry and run `glc run`.

* [A. Interactive relay](examples/pty_relay.gl) — local trusted `/bin/sh -i`.
  Enter `tty`, `stty size`, resize your window, run `sleep 30`, press Ctrl+C,
  then `exit`. Ctrl+] force-closes. A reader task forwards output; timed raw
  host reads forward keys and check dimensions. `endSession()` restores the
  host after normal completion or caught failures. Noninteractive input skips
  the demo. Don't use this unfiltered relay with an untrusted child.
* [B. Deterministic exchange](examples/pty_program.gl) — wait for a readiness
  byte after echo is disabled, send a line, drain through EOF, verify exit.
* [C. Independent terminals](examples/pty_concurrent.gl) — two readers, two
  sizes, cancel one operation, then resume reading the same live child.
* [D. Reattach manager](examples/pty_manager.gl) — a session owner, a permanent
  reader with a 32 KiB tail, one input task and an acknowledgement per message.
  A consumer disconnects and rejoins after more output. Only the owner closes
  the terminal. This is an in-process example, not persistent storage.

## Imports and exact interface

```gl
import { Pty, PtyOptions, PtySize, PtyExit, PtyError, ptyOptions, spawnPty } from "std/pty"
import { CancellationToken, cancellationToken, cancel, spawn } from "std/task"
```

`Pty` is an opaque, shared, reference-counted handle, not a raw fd. Copies
refer to the same terminal, child, status and close state. The record types
and top-level functions are:

```text
PtyOptions = { executable: string, args: string[], cwd: string, env: string[],
               clean: bool, term: string, cols: int, rows: int }
PtySize    = { cols: int, rows: int }
PtyExit    = { code: int | null, signal: int | null }
PtyError   = { operation: string, kind: string, message: string, errno: int, written: int }

ptyOptions(executable: string, args: string[]): PtyOptions
spawnPty(options: PtyOptions): Pty throws PtyError
```

Methods on a `Pty` (call as `child.read(4096)`, etc.):

```text
pid(): int
size(): PtySize throws PtyError
resize(cols: int, rows: int): void throws PtyError
read(limit: int): string | null throws PtyError
readBytes(limit: int): u8[] | null throws PtyError
write(data: string): int throws PtyError
writeBytes(data: u8[]): int throws PtyError
writeAll(data: string): void throws PtyError
readCancellable(limit: int, timeoutMs: int, stop: CancellationToken): string | null throws PtyError
readBytesCancellable(limit: int, timeoutMs: int, stop: CancellationToken): u8[] | null throws PtyError
writeCancellable(data: string, timeoutMs: int, stop: CancellationToken): int throws PtyError
writeBytesCancellable(data: u8[], timeoutMs: int, stop: CancellationToken): int throws PtyError
writeAllCancellable(data: string, timeoutMs: int, stop: CancellationToken): void throws PtyError
interrupt(): void throws PtyError
signal(sig: int): void throws PtyError
signalGroup(sig: int): void throws PtyError
signalForeground(sig: int): void throws PtyError
poll(): PtyExit | null throws PtyError
wait(): PtyExit throws PtyError
waitCancellable(timeoutMs: int, stop: CancellationToken): PtyExit throws PtyError
closeGracefully(graceMs: int): PtyExit throws PtyError
close(): void
```

### Launch contract

* `ptyOptions` supplies `cwd: ""` (inherit), `env: []`, `clean: false`,
  `term: "xterm-256color"`, `cols: 80`, `rows: 24`. Change the record before
  spawning. Validation happens in `spawnPty`, not in the options constructor.
* `executable` and any nonempty `cwd` must be absolute (at most 4095 bytes;
  the OS can impose stricter limits). The executable becomes `argv[0]` and
  `args` supplies subsequent arguments **verbatim**. Empty arguments, spaces,
  `$`, quotes and wildcards are ordinary bytes. No PATH lookup, implicit
  shell, quoting, tilde expansion or fallback interpreter. A script needs a
  valid interpreter declaration. To run a shell choose it explicitly, e.g.
  `ptyOptions("/bin/sh", ["-i"])`. Never interpolate untrusted shell code.
* `env` is an array of `KEY=value` additions/replacements or bare `KEY`
  removals. Only the first `=` separates the name, so `A=` is an empty value,
  not removal. Empty names, duplicate keys and `TERM` entries are invalid.
  Set `term` directly (1–255 bytes); match the capabilities of your renderer.
  `clean: true` starts with no inherited variables. Example:
  `options.env = ["LANG=C", "PRIVATE_TOKEN", "PATH=/usr/bin:/bin"]`.
  The parent environment and cwd are never changed. Avoid concurrent foreign
  `setenv`, `unsetenv`, `putenv` or process-wide `chdir` during launch.
* No embedded NUL in paths, args, environment entries or TERM. Up to 4095
  arguments and 1024 environment changes, 131071 bytes per argument/entry,
  1 MiB total explicit argv and env including TERM and terminators; also at
  most 1 MiB inherited environment and 8192 resulting entries. Kernel
  `ARG_MAX` and per-string limits may be lower. Dimensions are 1–65535 each.
* `openpty` allocates a fresh master/slave pair. The launch thread prepares
  argument/environment vectors, signal data, window size and a close-on-exec
  error pipe before `fork`. Gale coordinates this window with `std/command`.
  The child resets signal dispositions, creates a session (`setsid`), acquires
  the controlling tty (`TIOCSCTTY`), duplicates the slave onto 0/1/2, closes
  extra descriptors, optionally changes directory, clears the signal mask and
  calls `execve`. The post-fork path uses only scalar operations and direct
  Unix calls, not Gale allocation, tasks, locks, logging or callbacks. No
  external helper, emulator process, new library dependency or compiler flag.
  Only the caller thread's mask changes transiently; the host terminal and
  process-wide signal dispositions aren't changed.
* The parent closes its slave and blocks on the launch report. Setup, cwd and
  `execve` errors return a `PtyError` and reap the failed child. A successfully
  launched program exiting 127 is **not** a spawn error. There is no spawn
  deadline; filesystem access and OS process creation can block. As with any
  close-on-exec handshake, a fatal external signal before exec can also close
  the report pipe. The host must have descriptors 0–2 open and normal
  `SIGCHLD` ownership (no external reaper, ignored SIGCHLD or `SA_NOCLDWAIT`).

### Bytes, backpressure and cancellation

`read` returns **some** bytes, never a complete-line or UTF-8 guarantee. The
limit is 1–1048576 bytes. `null` means terminal EOF, not silence, timeout or
exit status. Hangup readiness is not itself EOF: drain until a zero read or
Linux's PTY-master `EIO` after the slave closes. EOF is sticky. A child can
close its stdio and continue running, or a descendant may hold the slave open
after its leader exits. Use timed reads if that matters.

Gale strings are length-delimited; embedded zeroes, malformed UTF-8 and ANSI
bytes are preserved. Use `readBytes`/`writeBytes` or `std/bytes.toBytes` and
`fromBytes` when arrays are more convenient. Decode incrementally **after**
framing. The terminal driver itself can echo input, convert CR/LF, buffer
canonical lines or process controls. This differs from pipes. Have the child
select raw/no-echo mode for byte-transparent protocols.

`write`/`writeBytes` return the number accepted, at most 65536 per call. Empty
writes are no-ops. `writeAll` loops; its cancellable variant uses one deadline
for the whole string. On error `written` is the number already accepted by
that call. Never retry the whole payload blindly. Kernel acceptance does not
mean the child consumed it. There is no unbounded runtime queue. If a reader
falls behind the child can block; if the child stops reading the writer can
block. Drain concurrently. Bound application queues by bytes, not just count;
`std/task.Channel` by itself has no capacity limit.

Use one ordered writer and one reader per terminal. They can run at the same
time as resize, signal, wait, or close, each in its own task. Individual
overlapping operations in the same direction can return `busy`; do not rely
on concurrent `writeAll` calls being atomic across partial writes. A short
state lock protects the descriptor and PID; nonblocking reads/writes release
it before polling. A closing master is not physically released while an I/O
lease could still use its descriptor. No task has to unlock a blocked reader
to resize or write. These are blocking task APIs, not async event loops.

`timeoutMs` is 0 (no deadline) or 1–2147483647 monotonic milliseconds. For a
timeout alone pass `cancellationToken()`. Pass a shared token and `cancel` it
from another task to stop just the associated operations. Cancellation is
one-way; create a fresh token for the next operation. I/O checks at intervals
of at most 20 ms while polling, wait at most 10 ms plus scheduling/syscall
delays. Completion may win a race. Neither timeout nor cancellation sends a
signal, closes the master, reaps a running child or rolls back bytes.

### Signals, resizing and shutdown

* `size` reads the kernel size. `resize` uses `TIOCSWINSZ`; the driver sends
  `SIGWINCH` to the foreground group when the size changes. No host resize
  handler is installed. Forward your own viewport changes.
* `interrupt()` writes byte 3 (ordinary Ctrl+C). Likewise write
  `fromByte(4)` for Ctrl+D or `fromByte(26)` for Ctrl+Z. In canonical mode
  with standard settings these mean end-of-input at an empty line, and
  suspend, respectively. Ctrl+D is **not** a half-close. Raw mode, remapped
  controls or disabled ISIG change their meaning. An interactive shell can
  survive Ctrl+C while its foreground job is interrupted.
* `signal` targets the leader PID. `signalGroup` targets its original process
  group, **not** a job-control shell's separate foreground job.
  `signalForeground` uses the master's `TIOCSIG` ioctl so no numeric foreground
  process group has to be looked up and then signalled after a race. Signal
  numbers are OS values (INT 2, KILL 9, TERM 15); Linux limits `TIOCSIG` to
  INT, QUIT and TSTP. Prefer Ctrl+C for keyboard semantics. A process may
  ignore catchable signals. Never use `pid()` as authority to signal later.
* `poll()` is nonblocking; `null` means the leader has not terminated.
  `wait()` and `waitCancellable` return its cached final status: **either**
  `code` (including nonzero exits) **or** `signal`, not `128 + signal`.
  Concurrent waiters share one reap. Reaping does not close the master or
  consume output. The runtime serializes ownership checks, `waitpid` and
  signals; after reaping it will not signal a potentially reused PID/group.
* For lossless normal completion, keep reading until EOF, wait, then close.
  Have an owner poll or wait even when no client is connected. There is no
  background reaper. A stopped child is not an exit; set a shutdown deadline.
  Where possible send the program's own quit command first, then continue
  draining, and escalate only after the deadline.
* `close()` is idempotent across all copies. It stops new I/O, requests
  SIGKILL for a still-owned leader group, releases the master after outstanding
  polls unwind, and waits for the leader to be reaped. It can discard queued
  output. Last reference release performs the same cleanup; prefer explicit
  close. A task still holding a copy keeps the resource alive. `wait` remains
  usable after close. `closeGracefully(graceMs)` first requests group SIGTERM
  and polls up to the grace period (0 skips directly to force), then closes
  and returns status. Drain in another task during grace. Grace is **not** a
  bound on final OS reaping. If graceful shutdown throws, call `close()` in
  the error path.
* A session is not a process tree supervisor. Master hangup and the OS's
  job-control rules can notify foreground jobs. Detached descendants, groups
  other than the leader's, or programs ignoring hangup can outlive the owner;
  arrange stronger containment externally where required. Uninterruptible
  kernel waits can delay teardown. Process crash, `exit`, panic or SIGKILL
  cannot guarantee normal last-release cleanup.

### Errors and platforms

Branch on `PtyError.kind`: `invalid` (configuration or range), `closed`,
`busy`, `timeout`, `cancelled`, `exited` (signal after reap), or `os`.
`operation` identifies the failing step (`spawn`, `size`, `resize`, `read`,
`write`, `signal`, `timeout`, `wait`); `message` is diagnostic, `errno` is
zero unless an OS code is available. Errors are not EOF and do not imply
child death. Do not expose host diagnostics or configuration secrets directly
to remote clients.

Targets are 64-bit macOS and Linux (glibc). The native backend runs on Apple
silicon; LLVM covers those hosts and Linux. Darwin closes descriptors through
`kern.maxfilesperproc`, not the current shell limit. Linux uses `close_range`
(kernel 5.9+; must also be permitted by seccomp), failing launch rather than
leaking descriptors on unsupported systems. Linux requires mounted devpts and
access to `/dev/ptmx`. No native Windows/ConPTY implementation. The local
implementation run covered macOS arm64 on both backends; **Linux execution is
unverified here**. [Linux CI](../tests/linux-llvm.sh) exercises the LLVM
fixtures. No claim of a local Intel macOS run either.

## Downstream integration guide

1. Rebuild the **matching** compiler and project tool from this checkout. Use
   `cargo build --locked --offline -p galec --bins` with LLVM 23.1. Use the
   resulting absolute `target/debug/glc` from the application directory. Old
   installed binaries do not gain a module by copying its `.gl` file. No FFI,
   `--link-object`, extra package or helper is needed in the application.
2. Give the application a session registry keyed by unguessable IDs and
   scoped to an authenticated principal. Validate the requested executable,
   arguments, cwd, environment, resources and allowed working roots **before**
   spawn. Prefer a clean environment with an explicit allowlist. A PTY runs
   arbitrary code with the service account's privileges; use OS isolation.
   Never treat a user-controlled cwd as a sandbox or serve arbitrary programs
   just because a client has a token.
3. Keep the `Pty`, an ordered input worker, a dedicated output reader, an
   owner cancellation token and a bounded byte replay ring in the session.
   Never hold a registry mutex during I/O. Have one task track exit; publish
   final status after output drain or an explicit truncation deadline. Apply
   per-user/session limits, idle expiry and a policy for orphaned jobs.
4. Attach consumers with their **own** cancellation tokens. On disconnect,
   drop the subscriber, not the terminal. Reattach with a cursor; signal gaps
   and require resynchronization if bytes have been evicted. Route resize and
   control through the same authorization and ordering policy as input.
   Explicit close, expiry or server shutdown should stop producers, drain or
   time out, close, wait, join workers and remove the session. See [D](examples/pty_manager.gl).
5. Keep sessions outside replaceable request handlers. [The service fixture](../tests/pty_service.gl)
   exercises authenticated typed RPC resize while a reader is blocked, a
   compatible [dev reload](hot-reload.md), then a bad edit retaining the last
   good handler and child. ABI-changing restarts, host crashes and deployments
   do **not** preserve in-memory handles. A separate supervised service is
   needed for survival across actual process restarts.

### Browser transport assessment

The existing [RPC and SSE stack](rpc.md#streaming-and-packaging) can support
an initial terminal UI. Use authenticated POST procedures for authorized
create/input/resize/signal/close and an authenticated streaming subscription
for output, gaps and exit. SSE is text and one-way, not a binary duplex
socket. Base64 each **byte** payload before JSON, including input (about 33%
wire overhead); decode before feeding the browser terminal. Do not assume
UTF-8 chunk boundaries. A streaming `fetch` client can send bearer headers;
native `EventSource` cannot set arbitrary headers. Avoid tokens in URLs.
Use TLS, origin checks, CSRF protection where applicable and per-session
authorization on every attach and action. Don't log raw keystrokes or output.

Use monotonically increasing byte offsets as event IDs and resume after the
last acknowledged offset. Batch small chunks within a short latency budget,
cap encoded frame sizes and subscriber lag, apply backpressure or drop slow
subscribers with an explicit gap. Bound replay and input queues; serialize
input with sequence numbers and acknowledge accepted bytes. Never blindly
retry a timed-out keystroke request. Account for long-lived SSE worker slots,
heartbeats, proxy buffering and reconnects. The API does not supply replay,
a terminal renderer, transport quotas or end-to-end delivery receipts.

Terminal output is **untrusted active content**. Render with a hardened
terminal component, not HTML injection. Disable or explicitly gate OSC
clipboard, hyperlinks, file operations, device query replies and other
privileged escape side effects. `std/terminal.plain` is appropriate for plain
host display, not an emulator. For high-rate bidirectional sessions, a future
native WebSocket transport with binary frames and bounded flow control would
avoid base64 and POST/SSE ordering overhead; it is not part of this module.

## Verification

```sh
GALE_LEAKCHECK=1 target/debug/galec run tests/run/pty.gl --backend native
GALE_LEAKCHECK=1 target/debug/galec run tests/run/pty_tasks.gl --backend native
python3 tests/pty.py target/debug/glc --backend native
# The test runner calls Gust by its internal name, native. Repeat with --backend llvm.
```

The [Gale fixtures](../tests/run/pty.gl) and [task tests](../tests/run/pty_tasks.gl)
use real Unix tools. [The Python harness](../tests/pty.py) is test-only; it
checks inherited descriptors, repeated launch/reap/cleanup, actual host relay
termios restoration, job control and live RPC reload. Applications do not
need Python.
