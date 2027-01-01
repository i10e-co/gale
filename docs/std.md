# Standard library

## builtins

**Built-ins need no import.** They cover language fundamentals, everyday operations on native types, and conversions between them. You can trim a string with `name.trim()` or convert a number with `int(price)` in any file.

**Import a standard library module** for specialized algorithms, encodings, or external resources. To turn a string into UTF-8 bytes, import `encode` from [std/text](#text). To read a line, import `readLine` from [std/io](#io).

### By type

- [String](#built-ins--strings): search, slice, and transform UTF-8 text.
- [Integer](#built-ins--integer): convert whole numbers, parse text, and create ranges.
- [Float](#built-ins--float): convert and parse floating-point numbers.
- [Boolean](#built-ins--boolean): combine conditions and compare values.
- [Array](#built-ins--arrays): access, change, and sort elements.
- [Map](#built-ins--map): store and look up values by key.

### Across types

- [Comparison and hashing](#built-ins--comparison-and-hashing): select ordered values and compute hashes.
- [Assertions and failures](#built-ins--assertions-and-failures): check assumptions and stop execution.
- [Type information](#built-ins--type-information): inspect types and record fields.
- [Package metadata](#built-ins--package-metadata): read the package name and version.

### String

Use a `string` for UTF-8 text and a `u8[]` for bytes you want to edit or that might not be text, like a photo. A string is immutable: `text.trim()` returns a new value and leaves `text` alone. String methods are built in. You don't need an import.

UTF-8 stores a Unicode **code point** (a number assigned to a letter, symbol or other part of text) in one to four bytes. `length` gives the byte count without scanning the string. `codePointCount()` scans the text. A visible character can combine several code points, such as a letter and a separate accent.

A **byte offset** counts bytes from zero. In `"café"`, `é` occupies bytes 3 and 4. Search results are byte offsets, so you can pass them directly to `slice`. See [string members](#built-ins--api-string-members) for usage and [std/text](#text) to convert between strings and bytes.

`string(x)` converts any value to the same text that `print` displays. `+` joins two strings. A template string such as `` `${a} and ${b}` `` joins any values.

### Integer

Use `int` for signed 64-bit whole numbers. Integer division rounds toward zero: `7 / 2` is `3`. The remainder `7 % 2` is `1`.

Use `int(x)` or a narrower type such as `u8(x)` to convert a number. If the result does not fit, the program stops. For text that might not be a number, use `parseInt` and handle `null`.

### Float

Use `float` for 64-bit floating-point numbers. Convert before dividing to keep the fractional part: `float(7) / 2.0` gives `3.5`, but `float(7 / 2)` gives `3.0`.

Use `parseFloat` for text. For roots, powers, and trigonometry, import [std/math](#math).

### Boolean

A `bool` is either `true` or `false`. Comparisons such as `count > 0` produce booleans. Combine conditions with `&&` (and) or `||` (or), and negate one with `!` (not).

### Array

`T[]` has these members. Members marked `inout` change the array, so the array must be a variable.

Choose `items.sort()` to change the order of a writable array. To keep the original order, use `let sorted = items` and call `sorted.sort()` instead. `sort` needs ordered elements (`Ord`); `sortBy` lets you supply the comparison yourself. For example, `users.sortBy((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0)` keeps users with equal names in their original order. See [generic methods](handbook.md#generic-types-and-methods).

### Map

Choose a map when each key should have one current value. Calling `set` twice with the same key replaces the first value. Use `has` if only membership matters, or `get` when you need the value. A missing key gives `null`, so `??` can supply a default without replacing a stored zero.

```gale
export function main(): void {
  let ages = new Map<string, int>()
  ages.set("ada", 36)
  assert((ages.get("ada") ?? 0) == 36)
}
```

A key can be any type that `==` can compare: numbers, strings, booleans, and arrays, structs and unions of these.

### Comparison and hashing

Use `min` and `max` to choose between two ordered values. Equal values have equal hashes, but matching hashes do not prove equality.

### Assertions and failures

Use `assert` to check a condition that must hold. Use `panic` to stop with a message. For failures a caller can recover from, see [Errors and Logging](#errors-and-logging).

### Type information

Get field names without constructing a record or registering it at runtime.

```gale

type Product = { sku: string, price: int }

export function main(): void {
  assert(fieldNames<Product>() == ["sku", "price"])
  assert(typeName<int>() == "int")
}
```

Field order follows the declaration. Use names for headings and diagnostics, not permanent wire identifiers. Use [JSON codecs](#json) to check actual values against a type.

### Package metadata

Run in a project with a `gale.toml` manifest. Read the package identity at compile time, not from the working directory.

```gale
import { print } from "std/io"

export function main(): void {
  print(`${packageName} ${packageVersion}`)
}
```

A library gets its own package metadata, not the caller’s. Rebuild after changing the manifest. Use [Process](#process) for runtime arguments and environment variables.

## gale/sqlite

### Open a SQLite journal

Import the optional `gale/sqlite` package to persist workflow state. Choose a persistent, writable directory owned by the service. Use a dedicated database file.

```gale
import { sqlite } from "gale/sqlite"
import { open, DurableError } from "std/durable"

export function main(): void throws DurableError {
  let store = open(try sqlite("jobs.db"))
  try store.driveUntilIdle()
}
```

Register workflows before driving an existing journal. Use one active driver per journal. Stop writers and back up the database before migration. Opening or initializing the database can throw `DurableError`. Only programs that import this adapter require SQLite. See [Durable](#durable).

## std/math

## std/text

## std/json

### Choose typed or dynamic decoding

[Typed JSON](codecs.md): `stringify(value)`, `decode` and `schema<T>()` derive directly from concrete types.

`parse` validates once. Errors have `message` and a byte `offset`. Use `doc.get(pointer)` for a subtree, `doc.string(pointer)` for a decoded string, `doc.integer(pointer)`, `doc.number(pointer)` or `doc.boolean(pointer)` for other scalars, and `doc.raw(pointer)` for re-encoded JSON. A JSON `null` is a document whose raw text is `"null"`; only a missing target returns Gale `null` from `get`. The empty pointer selects the root. For example, `(try parse(source)).string("/items/0/name")` looks up the first item's name. See [document tests](../tests/run/json_document.gl).

`quote(value)` encodes one JSON string. The compatibility helpers `getString(source, pointer)` and `getRaw(source, pointer)` parse on every call. `getString` returns `null` for a non-string, absence or invalid input. `getRaw` returns `""` for absence or invalid input. All parsing and serialization are Gale code.

### Check a request body

Derive a validator from a record type. Inspect the first issue before using the value.

```gale
import { codec, validate } from "std/json"

type Order = { count: int }

export function main(): void {
  const binding = codec<Order>()
  const good = validate(binding, `{"count":2}`)
  assert(good.issues.length == 0)
  const bad = validate(binding, `{}`)
  assert(bad.issues[0].code == "schema.missing")
  assert(bad.issues[0].path == ["count"])
}
```

A missing key differs from an explicit null. Each issue path contains property names and zero-based array indexes. Keep raw input out of client errors.

### Constrain values

Use `integerRange` for portable bounds. Apply `refine` after structural checks for application rules. A custom runtime transformation cannot be exported as a faithful JSON Schema. See [Schemas](#schemas).

## std/memory

### Inspect native layout

`sizeOf<T>()`, `alignOf<T>()` and `bitCast<From, To>(value)` are safe. The cast reinterprets equal-width numeric representations. Use `T[N]` and `type Name = extern "C" { ... }` for inline values with natural padding, up to 65,536 bytes. Pass native records by pointer, not by value. Do not transmit uninitialized padding.

Inside `unsafe`, `zeroed<T>()` initializes a native aggregate. `addressOf(&value)`, `address(p)`, `pointer<T>(addr)`, `offset(p, count)`, `load(p)` and `store(p, value)` require live, aligned storage. An offset counts elements. `store` does not release old contents. `bytesAddress(s)` borrows bytes; do not retain that address after the string dies or mutate its contents. `loadByte`, `storeByte`, `loadInt` and `storeInt` operate at integer addresses.

`staticWord()` gives each source site one shared zero-initialized word. Atomic load, store, add and compare-and-swap (`atomicLoad`, `atomicStore`, `atomicAdd`, `atomicCAS`) require 8-byte alignment and provide sequential consistency. Add and CAS return the old word. `functionAddress` is for named, non-generic native callbacks, not closures. `invoke` expects a callback taking one `int` and returning `void`. See the [arena example](../tests/run/inline_layout.gl), [atomics test](../tests/run/memory_atomic.gl) and [declarations](../std/memory.gl).

```gale
import { sizeOf, alignOf } from "std/memory"

export function main(): void {
  assert(sizeOf<u8[4]>() == 4)
  assert(alignOf<u8>() == 1)
}
```

## std/pool

### Store linked nodes

`Pool<T>` stores items that refer to each other by `Handle<T>`. Use it for trees and graphs.

```gale
import { Pool, Handle } from "std/pool"

type Node = { value: int, children: Handle<Node>[] }

export function main(): void {
  let tree = new Pool<Node>()
  const root = tree.add({ value: 1, children: [] })
  tree[root].value = 2
  assert(tree[root].value == 2)
}
```

## std/io

For binary files, use `readBytes(path)` and `writeBytesAtomic(path, data)`. `readFile` and `readOptional` report invalid UTF-8 as a read error.

### Format output

`print` shows strings as they are. Inside arrays and objects, strings get quotes: `["a", "b"]`. Whole-valued floats print without a trailing `.0`: `10.0` prints as `10`, and `2.5` prints as `2.5`.

### Read and write files

`writeFile` replaces the whole file. Handle an `IoError` or pass it to the caller. Use [file results](#io) for atomic updates or to distinguish a missing file from a failed read.

```gale
import { writeFile, readFile, IoError } from "std/io"

export function main(): void throws IoError {
  try writeFile("note.txt", "Ready")
  assert((try readFile("note.txt")) == "Ready")
}
```

### Replace a file atomically

Write to a new path in a writable directory. Check the error string before reading the result.

```gale
import { randomUUID, writeAtomic, readOptional, removeFile } from "std/io"

export function main(): void {
  const id = randomUUID()
  assert(id != "")
  const file = "sample-" + id
  assert(writeAtomic(file, "saved") == "")
  const result = readOptional(file)
  assert(result.error == "" && !result.missing)
  assert(result.data == "saved")
  assert(removeFile(file) == "")
  assert(readOptional(file).missing)
}
```

Check `missing` separately from `error`. A successful read of an empty file has neither. Atomic replacement uses a private temporary file and rename; it does not serialize concurrent writers.

### Coordinate writers

Use a dedicated lock file. Treat `busy` as contention. Closing any descriptor for the same inode can release process-wide POSIX locks. Checking a file’s mode does not lock it.

### Build and split a path

Join a directory and a file name without accessing the filesystem. An absolute second path replaces the first.

```gale
import { join, parent, basename } from "std/io"

export function main(): void {
  const file = join("logs", "app.log")
  assert(parent(file) == "logs")
  assert(basename(file) == "app.log")
  assert(join("logs", "/tmp") == "/tmp")
}
```

A trailing slash gives an empty basename. A name without a slash has parent `.`. Joining does not resolve symlinks or remove `..`. Do not use it to check whether an untrusted path stays inside a directory.

## std/process

### Read configuration

Use `env` for optional process settings. A missing variable returns `null`; an empty variable returns an empty string. Parse and validate numeric settings before use. Keep credentials out of command-line arguments and logs. Use [Time](#time) for elapsed measurements.

### Check the exit status

`run` executes an absolute program path followed by literal arguments. There is no shell or `PATH` search. Use `""` to inherit the environment or one `KEY=value` to override a variable. Input is closed via `/dev/null`. This is not a sandbox. Foreground POSIX use only: temporary signal handlers are process-wide. The caller must authorize effects before launching anything.

`code` is the child exit status or 128 plus its signal. `timedOut` and `interrupted` distinguish a deadline (code 124) or foreground interrupt (130) from a child returning those numbers normally. The timeout must be 1–600 seconds. Invalid arguments, launch failures, capture failures and exceeding 64 MiB throw `CommandError`. There is no automatic retry. The process group is stopped on cancellation and the leader reaped.

`output` is merged stdout and stderr stored as a `u8[]`, not sanitized terminal text. If `omitted` is positive it contains the first and last 15,000 bytes; decode each half independently. Presentation, terminal escape filtering and clipping notices are caller policy.

```gale
import { run, CommandError } from "std/process"
import { print } from "std/io"
export function main(): void throws CommandError {
  const result = try run(["/bin/echo", "$HOME stays literal"], 5, "")
  print(result.code)
}
```

### Duplex child processes

For a long-running, nonterminal protocol, use `spawnChild`. `childOptions(executable, args)` takes an absolute executable path and literal arguments, without a shell or PATH lookup. Set `cwd` to an absolute directory (empty inherits), `env` to an array of `NAME=value` overrides or bare names to remove, and `clean` to true to skip inheriting the environment. The launcher does not set `TERM`. Stderr is inherited, never mixed into stdout.

```gale
import { decode } from "std/text"
import { childOptions, spawnChild, ChildError } from "std/process"

export function main(): void throws ChildError {
  const child = try spawnChild(childOptions("/bin/cat", []))
  try child.writeAll("hello\n")
  try child.closeInput()
  let reply: u8[] = []
  while (true) {
    const chunk = try child.read(4096)
    if (chunk == null) break
    for (const b of chunk) reply.push(b)
  }
  assert(decode(reply) == "hello\n" && (try child.wait()).code == 0)
  child.close()
}
```

- `read(limit)` returns a `u8[]` of up to `limit` bytes (1–1048576) or `null` at EOF. Chunks need not align with messages. `writeAll(text)` sends UTF-8 and `writeAllBytes(data)` sends arbitrary bytes. Each completes or throws with `written` indicating progress. `closeInput()` sends EOF without closing stdout. For large exchanges read and write concurrently to avoid backpressure deadlocks. Copies share one reader and one writer; overlapping operations in the same direction can fail with `busy`.
- `pid()`, `signal(sig)`, `signalGroup(sig)`, `poll()` and `wait()` control the child. `poll()` returns `null` while running; `wait()` returns a cached `ChildExit` with `code` or `signal`. Drain stdout before waiting. `close()` force-stops a running child group, reaps the leader and releases descriptors. Close explicitly on error or cancellation.
- `readCancellable(limit, ms, token)`, `writeAllCancellable(data, ms, token)` and `waitCancellable(ms, token)` accept a millisecond timeout (zero disables) and a `std/task` cancellation token. `ChildError.kind` distinguishes `timeout`, `cancelled`, `busy`, `closed`, `exited`, `invalid` and `os`. Cancelling an operation does not kill the process. See the [duplex tests](../tests/run/child.gl).

## std/terminal

### Choose an output stream

`isInteractive()` checks both standard input and standard output. `discardPendingInput()` succeeds only when standard error is a TTY and standard input is canonical, foreground and successfully flushed. It does not confer permission. `writeText(text)` writes without a newline and flushes, filtering controls on a terminal and preserving bytes on a pipe. `writeDiagnostic(text)` always filters controls and flushes standard error.

For simple line input use `std/io.readLine()`. For raw input, one foreground owner calls `beginSession(reset)` with a trusted 1–512 byte terminal restoration sequence, checks the boolean result of `rawMode(true)`, and uses `readByte(timeoutMs)` (0–255, -2 on timeout, -1 on EOF/error, negative timeout waits). `rawMode(false)` restores settings and discards queued input. `endSession()` restores settings and writes the reset sequence. Normal process exit and INT, HUP, TERM and QUIT have fallback restoration; uncatchable signals do not. Do not mix buffered line input with byte reads or change the terminal from multiple tasks.

`columns()` and `rows()` return the output terminal dimensions or zero. `displayWidth(text)` estimates cells using host character widths, not grapheme clusters. `plain(text)` filters controls and bidi overrides, drops carriage returns, preserves line feeds and expands tabs. `escape()` returns ESC. `writeRaw(text)` writes bytes to stdout without filtering: **only for trusted sequences**. Layout, editing, approval and selection belong in the application.

```gale
import { plain, writeText } from "std/terminal"

export function main(): void {
  writeText(plain("Ready") + "\n")
}
```

### Run a terminal program

Use `ptyOptions(executable, args)` and `spawnPty` to run an explicitly selected executable in a new Unix controlling terminal. `Pty` copies share one master and one cached exit status. Read bytes and write text or bytes, resize, send controls and signals, drain until EOF, wait and close. Cancellation stops an operation, **not** the child. For host raw mode use `std/terminal`; for bounded foreground capture use `std/process`.

See [exact signatures, launch and shutdown rules, platforms and four examples](pty.md) and the [application integration guide](pty.md#downstream-integration-guide).

```gale
import { decode } from "std/text"
import { ptyOptions, spawnPty, PtyError } from "std/terminal"

export function main(): void throws PtyError {
  const child = try spawnPty(ptyOptions("/bin/echo", ["Ready"]))
  let output: u8[] = []
  while (true) {
    const data = try child.read(1024)
    if (data == null) break
    for (const b of data) output.push(b)
  }
  const status = try child.wait()
  child.close()
  assert(status.code == 0 && (decode(output) ?? "").trim() == "Ready")
}
```

## std/time

### Measure elapsed time

Use a monotonic clock for elapsed time. Subtract two readings in the same unit.

```gale
import { nanos, sleepMs, unixMillis } from "std/time"

export function main(): void {
  const start = nanos()
  sleepMs(1)
  const elapsed = nanos() - start
  assert(elapsed >= 0)
  assert(unixMillis() > 0)
}
```

Use UTC epoch milliseconds for timestamps shared between processes, not for measuring durations. A wall clock can move backwards. Sleeping blocks the current thread and may take longer than requested. Nonpositive durations return immediately.

## std/task

### Coordinate workers

`spawn(f)` runs a function on a new thread. The function gets copies of the values it uses. At its end, the program waits for all tasks.

`withWorkers(count, worker, supervise)` starts a scoped group with worker indices 0 through `count - 1`. It runs `supervise()` on the caller and joins all workers before returning `true`. Invalid counts or thread creation failure return `false` without running either callback. Arrange for all workers to exit; joining does not cancel them.

`cancellationToken()` creates a `CancellationToken`. Copies share a one-way flag. `cancel(token)` requests cancellation, even if called multiple times. `isCancelled(token)` checks the flag. Cancellation is cooperative: check it in long-running loops or pass the token to `std/process.runCancellable(argv, seconds, overrideEnv, token)` or `std/http.sendCancellable(request, token)`. A pre-cancelled token prevents launch or transfer. An interrupted command uses the normal interrupt cleanup and result (code 130). When the HTTP request notices cancellation it throws `HttpError` with `message: "cancelled"`. A blocking system call can delay this check. Cancellation does not undo effects. Use a new token for independent work.

`Channel<T>` sends values between tasks. Copies of a channel use the same queue.

`Mutex<T>` holds a value that one task at a time can change. Copies of a mutex use the same value. `lock(f)` runs `f` with `inout` access to the value and returns what `f` returns.

```gale
import { Mutex } from "std/task"

export function main(): void {
  const counter = new Mutex(0)
  counter.lock((inout c) => { c += 1 })
  assert(counter.lock((inout c) => c) == 1)
}
```

Use `sleepMs(ms)` from [std/time](#time) to block the calling thread.

### Share an immutable value

Copy a handle to keep the backing value alive for several owners. Use `get` to read a value copy.

```gale
import { Shared } from "std/task"

export function main(): void {
  const config = Shared.of("ready")
  const worker = config.clone()
  assert(worker.get() == config.get())
}
```

A shared handle does not grant write access. For coordinated updates, share a [mutex](#mutexes) and hold the lock only while changing the value.

## std/log

### Choose a sink

`logger()` writes JSON lines to standard error. Use `child` with an application-issued request ID, then capture that logger in the task or handler. `emit` calls the field builder only when the severity is enabled. Check its boolean result for sink failure. The sink is synchronous: it has no queue to drain and must not call itself.

Keep raw exceptions in the handler. Use `diagnostic` for a reviewed code and source position, `wrap` for context, and emit once. Never use credentials or user input as event names, IDs, source labels or codes. The field filter accepts `count`, `attempt`, `status`, `durationMs` as decimal strings, `retryable` as a boolean and `method` as a recognized HTTP verb. It considers the first 16 fields, keeps the first accepted occurrence per key, and counts omitted entries. `monotonicMs` is process-relative; `timeUnixMs` is UTC epoch milliseconds.

```gale
import { child, memoryLogger, emit, info } from "std/log"

export function main(): void {
  const sink = memoryLogger(1)
  const log = child(sink.log, "req-1")
  assert(emit(log, info, "job.started", () => [], null))
  assert(!emit(log, info, "job.done", () => [], null))
  assert(sink.snapshot().dropped == 1)
}
```

Use [structured logging](#use-structured-logging) for JSON output on stderr. Use `debug`, `info`, `warn` or `error` for the minimum severity. The default is `info`.

### Trace one operation

Use `begin` to start a span. Use `spawnSpan` to inherit its provider and context when spawning work. Only accept a parsed `traceparent` from a trusted upstream. Use `measure` for integer samples and `finish` once at the handling boundary. Keep operation names, source labels and diagnostic codes static. A false result signals that the observation did not reach the local sink.

```gale
import { memoryLogger, memoryRoot, childSpan, measure, finish } from "std/log"

export function main(): void {
  const sink = memoryLogger(3)
  const root = memoryRoot("api", "request", sink)
  const work = childSpan(root, "lookup")
  assert(measure(work, "counter", "items", 1))
  assert(finish(work, null))
  assert(finish(root, null))
  assert(sink.snapshot().events.length == 3)
}
```

### Inspect a capture

Run `glc trace run -- ./app` for an executable instrumented with `begin`. Use `glc trace list SESSION --failed` and `glc trace show SESSION TRACE`. The in-memory provider above writes only to its supplied sink. Avoid user IDs as metric names. Keep credentials and request bodies out of span labels.

## std/durable

### Recover a workflow

[Five-minute quickstart and recovery guarantees](durable.md) · [Runnable example](examples/durable.gl)

`open(adapter)` creates a workflow store with a [pluggable journal](durable.md#implementing-an-adapter). `durableWorkflow(name, version, callback)` registers a workflow; `start(id, input)` creates or recovers its run. Use `openRun`, `driveUntilIdle` or `serve` on the store. A `Run` journals `step`, `effect`, `sleep` and `waitFor`; a `Handle` supports `status`, `result`, `history`, `signal` and `cancel`. Use `step` only for repeatable work. For external effects choose `withIdempotencyKey` or `stopIfUncertain` explicitly. This does not guarantee exactly-once delivery.

Drivers are serial unless you use `driveUntilIdleWith(limit)` or `serveWith(stop, limit)` (1–64). `handle.cancel()` persists a stop and signals `run.cancellationToken()`; stopping a driver just drains it. `stepWithRetry` and `effectWithRetry` accept a `retry(n)` policy and classified failures. Use `snapshot`, `operations`, `cancellationRequested`, `uncertainEffect`, `resolve` and `resolutions` for inspection and reconciliation. See [recovery rules and examples](durable.md#driving-independent-runs).

```gale
import { retry } from "std/durable"

export function main(): void {
  let policy = retry(3)
  policy.maxElapsedMs = 30000
  assert(policy.maxAttempts == 3)
}
```

The attempt limit includes the first call. Pass the policy to a retryable step. Retry only classified transient failures. Reconcile an uncertain external operation before resuming.

## std/net

### Set connection deadlines

`listen(address)` binds a TCP listener and `localAddress(listener)` reports the bound address. Use `127.0.0.1:0` for an ephemeral local port. Only numeric `IP:port` or `[IPv6]:port` addresses are accepted. `connect(address, timeoutMs)` and `accept(listener, timeoutMs)` return a `TcpStream`. They block up to the requested timeout (1–2147483647 ms), also used for subsequent socket reads and writes. A `NetError` has `operation`, `message` and `timedOut`. No automatic retries, DNS resolution, TLS or framing.

`read(stream, limit)` returns `u8[]` and reads 1–16777216 bytes at most. A short read is data; `null` means orderly EOF. `writeAll(stream, data)` sends text and `writeBytes(stream, data)` sends a byte array until complete or throws. A failure can follow a partial write; timeouts apply per socket operation, not the entire transfer. `finish(stream)` shuts down the write half so the peer can see EOF before sending a reply. Copies share the socket; the last owner closes it. See [the binary echo test](../tests/run/net.gl).

`localEndpoint(stream)` returns the local IP and port. `disconnected(stream)` peeks without consuming data and reports EOF (including peer write half-close) or an error, not a guarantee of liveness. `acceptWithTimeout(listener, waitMs, ioMs)` separates the accept wait from socket timeouts. `readTimeout(stream, limit, timeoutMs)` and `writeAllTimeout(stream, text, timeoutMs)` or `writeBytesTimeout(stream, bytes, timeoutMs)` bound a single read or a whole write without changing the socket timeout. `readCancellable(stream, limit, timeoutMs, stop)` and `writeAllCancellable(stream, data, timeoutMs, stop)` also check a `std/task` cancellation token before I/O and between waits of at most 100 ms. Cancellation does not close the socket. It throws a read or write error (`message: "cancelled"`, `timedOut: false`). Both timeout and cancellation can follow a partial write; do not replay the buffer.

```gale
import { listen, localAddress, NetError } from "std/net"

export function main(): void throws NetError {
  const listener = try listen("127.0.0.1:0")
  const address = try localAddress(listener)
  assert(address.startsWith("127.0.0.1:"))
}
```

## std/http

### Handle transport failures

Buffered requests and responses use UTF-8 text. Invalid response text is an error. For binary downloads use `stream` and `readChunk`; for binary uploads use `writeChunkBytes`.

`send` takes `{ method, url, headers: string[], body, timeoutSeconds }`. Use `GET`, `HEAD`, `POST`, `PUT`, `PATCH`, `DELETE` or `OPTIONS`; GET and HEAD require an empty body. Transport and input errors throw `{ message }`; HTTP statuses, including 4xx and 5xx, are ordinary responses. See [the loopback example](../tests/run/http_loopback.gl).

`post` sends a blocking HTTP or HTTPS request. Pass each header as one line, such as `"Content-Type: application/json"`. Redirects are not followed. `status` is the HTTP status and `body` contains up to 16 MiB. On transport failure, including an oversized response, `status` is zero and `body` describes the error. `postTimeout(url, body, headers, seconds)` overrides the default 600-second deadline. Connection setup has a separate 15-second cap. The Gale HTTP/1.1 transport connects directly. It uses Security and CoreFoundation on macOS, OpenSSL on Linux. It verifies the certificate and server identity and never replays a failed request.

- `stream(request)` and `streamCancellable(request, token)` return `{ status, headers, body }` after final headers. Use [responseHeader and responseHeaders](http.md) for case-insensitive lookup. `readChunk(body)` returns `u8[]` and yields up to 16 KiB of bytes at a time, **not** a guaranteed text boundary. Only `null` means a complete response. The total response limit is still 16 MiB. A later failure invalidates provisional results.
- For a chunked upload, pass an empty body to `beginUpload(request, token)`, then call `writeChunk(upload, data)` and `finishUpload(upload)`. Read the returned response as above. `abortStream(handle)` discards the connection. Dropping the last handle has the same effect.
- The deadline includes all operations and time between them. Use `cancel(token)` from another task to interrupt a blocked call. `sendCancellable(request, token)` is the buffered equivalent.
- `httpClient()` opts into sequential reuse for a single origin. Pass it first to `streamWith`, `sendWith` or `beginUploadWith`, followed by the request and token. Copies share one client. Finish reading before another request. Only complete responses can leave an idle connection, for at most 16 requests and 15 seconds of idle time checked on checkout. Use `closeClient(client)` when idle. See [streaming](../tests/run/http_streaming.gl) and [reuse](../tests/run/http_reuse.gl).

### Route a request

Bind a loopback address and match the HTTP method and path before extracting parameters.

```gale
import { serve, response, matchPath, pathParam } from "std/http"
import { NetError } from "std/net"

export function main(): void throws NetError {
  try serve("127.0.0.1:8787", (req) => {
    if (req.method == "GET" && matchPath("/hello/:name", req.path)) {
      return response(200, "text/plain", pathParam("/hello/:name", req.path, "name"))
    }
    return response(404, "text/plain", "Not found")
  })
}
```

### Set request limits

`serve(address, handler)` binds a numeric TCP address and runs a fixed pool of concurrent workers. The handler must synchronize shared mutable state. `Request` has `method`, raw `path`, raw `query` without `?`, `headers: string[]`, binary-safe `body`, `token: CancellationToken` and `disconnected(): bool` (a best-effort cancellation or EOF/error signal). Don't retain the request beyond the transaction. `header(req, name)` is case-insensitive. `param(req.query, name)` reads the first matching form field with `=` (percent escapes and `+` as space). `matchPath(pattern, path)` matches whole segments; `pathParam(pattern, path, name)` extracts a `:name`. Path escapes decode once, preserving `+`; encoded separators, controls and dot segments don't match. Missing or invalid lookups return `""`.

`Request.body` and `Response.body` are byte arrays. Use `decode` from `std/text` to read a text request. `response(status, mime, body)` accepts text and `responseBytes` accepts bytes. Set `headers` to additional `Name: value` lines; framing and content type belong to the server. Invalid response metadata becomes 500. `sse` starts a close-delimited event stream. Inside the callback use `event(sink, id, data)` (each line becomes a `data:` field) and `heartbeat(sink)`; stop on false (write failure, cancellation, or CR/LF/NUL in the ID). Supply UTF-8 text. The callback holds one worker until it returns. HEAD skips the callback and all body bytes.

`serveOne(stream, handler)` handles one accepted connection. For graceful shutdown use `serveUntil(listener, handler, stop)` or `serveWith(listener, handler, stop, options)` with a `std/task` cancellation token and a `std/net` listener. Call `cancel(stop)` from another task, wait for the serve call to return, then release or reuse the listener. Accept, request reads and response writes check for shutdown between waits of at most 100 ms. Cancellation can truncate a reply. All four entry points return `void throws NetError`. See [loopback tests](../tests/run/server.gl).

### Stop work on cancellation

Cancellation is cooperative. Pass `req.token` to blocking operations such as `readCancellable`, `writeAllCancellable`, `std/http.sendCancellable` or `std/process.runCancellable`. Each request gets a fresh token, also available to SSE callbacks via the captured request. One monitor task per pool checks active handlers and streams about every 50 ms. It signals their tokens on shutdown, observed peer EOF/error or the optional handler deadline. `req.disconnected()` checks these conditions directly. A peer write half-close also counts as EOF, even if the client can still read the reply. `serveOne` has no background monitor; call `req.disconnected()` to probe for peer closure there.

Shutdown waits for handlers and stream callbacks to return. It cannot forcibly stop application code, interrupt a plain `Channel.receive()` or undo effects. Check `req.disconnected()` in long loops, bound waits on application resources and return when `sink.send` fails. After the transaction the token is cancelled, `disconnected()` returns true and `sink.send` returns false; retaining these callbacks does not hold the socket open.

The pool handles at most `workers` connections concurrently, including long-lived streams. When all workers are busy, new connections wait in the OS listen backlog or fail. There is no task or application queue per waiting connection. Prefer a long-lived pool over repeated starts: the runtime joins spawned threads at program exit. Budget memory for concurrent buffered bodies, temporary copies and application responses; `bodyLimit` bounds each request, not total memory. See the [concurrent load and cancellation test](../tests/run/server_lifecycle.gl).

### Configure the server

Start with `serverOptions`:

- `workers: 16` (1–128), `bodyLimit: 1048576` (0–16 MiB), `timeoutMs: 10000` (1–2147483647) for the complete request and separately for each output write. The server accepts one origin-form HTTP/1.1 request per connection, up to 16 KiB including request line and 100 ASCII fields, at most 65536 body fragments. No TLS, keep-alive or pipelining.
- Use `Content-Length` or `Transfer-Encoding: chunked`, never both. Chunk sizes are 1–16 hex digits; CRLF framing and a final zero chunk with an empty trailer section are required. The server buffers the decoded bytes under the same body limit and deadline before dispatch. Duplicate fields, other transfer codings, chunk extensions, trailers and upgrades are rejected. `Expect: 100-continue` is supported after header checks; other expectations return 417.
- `handlerTimeoutMs: 0` disables the handler deadline. Set 1–2147483647 ms to signal cancellation after that long, including streaming callbacks. If the handler returns after its deadline the server replies 503; an already started stream cannot change status and subsequent sends fail. This does not impose a hard limit on noncooperative code.
- `hosts: []` permits only the actual destination IP and port (also `localhost` for loopback). `origins: []` checks a supplied Origin against `http://` plus the validated Host. Nonempty lists **replace** the respective defaults with exact case-insensitive entries, e.g. `["api.example.org"]` and `["https://app.example.org"]`. Forwarding headers are not trusted. `cors: false` by default; true emits noncredentialed CORS for allowed origins and answers preflight for Content-Type, Authorization and Last-Event-ID.
- Host/Origin checks are not authentication. Nonbrowser requests without Origin are allowed. Bind loopback by default; use a trusted TLS proxy for external access, validate authorization in handlers, and don't mutate state on GET.

### Prepare a static response

Build the asset map once before serving requests. Use URL paths with a leading slash.

```gale
import { encode, decode } from "std/text"
import { asset, findAsset, Asset } from "std/http"

export function main(): void {
  let files = new Map<string, Asset>()
  files.set("/note.txt", asset("/note.txt", encode("Ready")))
  const note = findAsset(files, "/note.txt")
  assert(note != null && decode(note.body) == "Ready")
  assert(findAsset(files, "/missing") == null)
}
```

### Embed public files

Run `glc embed public src/site.gl` and import `assets` from `./site`. Return `serveAssets(req, assets, false)` from the handler. Regenerate after edits. Enable the single-page fallback only for browser routes; missing API paths should still return 404. Keep secrets outside the public directory. See [Create a Full-Stack App](#create-a-full-stack-app).

## std/rpc

### Call a typed procedure

Define a route and input and output types. Register a handler and exercise it without an HTTP listener.

```gale
import { route, typed, procedure, router, ok, invoke, context } from "std/rpc"

export function main(): void {
  const spec = typed<int, int>(route("double"))
  const endpoint = procedure(spec, (ctx, n) => ok(n * 2))
  const api = router([endpoint])
  const result = invoke(api, spec, context(), 4)
  assert(result.error == null && result.value == 8)
}
```

### Expose a route

Share the contract with [RPC Client](#rpc). Authenticate before invoking protected handlers. Declare allowed public faults on the route and keep internal error messages out of replies. Check the context’s deadline and cancellation token before starting expensive work. Use a subscription for multiple events, not a single result.

### Set a deadline and cancel a call

Reuse the server’s contract. Set a timeout for the entire exchange, including the response body.

```gale
import { client, call, route, typed } from "std/rpc"
import { cancel } from "std/task"

export function main(): void {
  let c = client("http://127.0.0.1:8787")
  c.timeoutSeconds = 5
  const spec = typed<int, int>(route("double"))
  cancel(c.token)
  const result = call(c, spec, 4)
  const fault = result.error
  assert(fault != null && fault.code == "cancelled")
}
```

A cancelled token prevents the request. Copies share the token. Create a new client for an independent call. Calls and subscriptions post JSON to `/rpc/<route.name>`.

### Consume events

Pass the last processed event ID to resume a subscription. The subscription invokes `feed.send(id, value)` for each decoded event and
`feed.heartbeat()` for `: keep-alive`. Callbacks run synchronously. Returning
false closes just that stream. Both early stop and clean EOF return null.
There is no automatic retry; save the last processed ID to resume explicitly.

Non-2xx replies carry a JSON `Fault` (`status`, `code`, `message`). An invalid
fault body yields code `http` with the HTTP status. Local faults have status
zero: `transport` for HTTP errors, `cancelled` for token cancellation and
`decode` for invalid output or malformed/incomplete events. A stream can fail
after delivering events. The size and deadline limits of `std/http` apply.

### Generate a client and a contract

Register all endpoints before generating output. Neither generator opens a socket.

```gale
import { route, typed, procedure, router, ok, openapi, typescript } from "std/rpc"

export function main(): void {
  const spec = typed<int, int>(route("double"))
  const api = router([procedure(spec, (ctx, n) => ok(n * 2))])
  assert(openapi(api).includes("double"))
  assert(typescript(api).includes("double"))
}
```

Write the OpenAPI document and TypeScript module to separate files. Regenerate both after changing a route or record. Check generated validators against sample inputs. Runtime-only checks still belong on the server. See [RPC](#rpc).
