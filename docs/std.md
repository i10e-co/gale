# Standard library

The standard library is written in Gale, in `std/`. The compiler builds it in. Functions marked as intrinsic in those files are built into the compiler.

## The prelude

Every file can use these names without an import.

| Name | What it does |
|---|---|
| `panic(message)` | Stops the program with a message and exit code 101 |
| `assert(condition)` | Stops the program on a false condition |
| `parseInt(text): int \| null` | Reads a whole number from text |
| `parseFloat(text): float \| null` | Reads a number from text |
| `hashOf(value): int` | A hash of the value. Equal values have equal hashes |
| `range(start, end): int[]` | The numbers from `start` up to `end`, without `end` |
| `min(a, b)` and `max(a, b)` | The smaller or larger of two numbers or strings |
| `Map<K, V>` | A hash table. See below |

### Conversions

A type name converts a value: `int(x)`, `float(x)`, `u8(x)`, `string(x)`. If the value does not fit in the new type, a number conversion stops the program. `string(x)` works for every type, and gives the same text as `print`.

### Arrays

`T[]` has these members. Members marked `inout` change the array, so the array must be a variable.

Choose `items.sort()` to change the order of a writable array. To keep the original order, use `let sorted = items` and call `sorted.sort()` instead. `sort` needs ordered elements (`Ord`); `sortBy` lets you supply the comparison yourself. For example, `users.sortBy((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0)` keeps users with equal names in their original order. See [generic methods](handbook.md#generic-types-and-methods).

| Member | What it does |
|---|---|
| `length` | The number of values |
| `push(value)` | Adds a value at the end (`inout`) |
| `pop(): T \| null` | Removes and returns the last value (`inout`) |
| `insert(index, value)` | Puts a value at an index (`inout`) |
| `removeAt(index): T` | Removes and returns the value at an index (`inout`) |
| `clear()` | Removes all values (`inout`) |
| `reverse()` | Reverses the order (`inout`) |
| `sort()` | Sorts numbers or strings from small to large (`inout`) |
| `sortBy(compare)` | Sorts with a function that returns a negative number, 0 or a positive number. The sort is stable (`inout`) |
| `slice(start, end): T[]` | A copy of part of the array |
| `concat(other): T[]` | A new array with the values of both |
| `map(f)` | Makes an array of the results of calling `f` on each item. |
| `filter(f)` | Keeps the items for which `f` returns `true`, in their original order. |
| `reduce(initial, f)` | Starts with `initial`. For each item, `f(result, item)` gives the next result. Returns the final result. |
| `forEach(f)` | Calls `f` once for each item, in order. It returns no value. |
| `find(f): T \| null`, `findIndex(f): int` | The first match or its index. If nothing matches, `find` returns `null` and `findIndex` returns `-1`. |
| `some(f)`, `every(f)` | `some` gives true for one or more values that `f` accepts. `every` gives true only for an array in which `f` accepts each value |
| `indexOf(value)`, `includes(value)` | Searches with `==` |
| `first()`, `last()` | The first or last value, or `null` |
| `isEmpty()` | True for an array with no values |
| `sum()` | The sum of an `int[]` or a `float[]` |
| `join(separator)` | Joins a `string[]` into one string |

### Strings

Strings cannot change. `text.trim()` returns the trimmed string and leaves `text` alone. Positions and lengths are in bytes: `"café".length` is 5. See [UTF-8 text](handbook.md#utf-8-text) before slicing at an arbitrary index.

| Member | What it does |
|---|---|
| `length` | The number of bytes |
| `slice(start, end)` | Part of the string, by byte index |
| `indexOf(part)` | The byte index of the first match, or -1 |
| `includes(part)`, `startsWith(part)`, `endsWith(part)` | Searches |
| `split(separator): string[]` | Splits at each separator |
| `trim()` | Removes spaces, tabs and line breaks at both ends |
| `toUpperCase()`, `toLowerCase()` | Changes the case of ASCII letters |
| `replaceAll(from, to)` | Replaces every match |
| `repeat(count)` | The string, `count` times |
| `charAt(index)` | The character that starts at a byte index |
| `byteAt(index): u8` | The byte at an index |
| `chars(): string[]` | Each character |

`+` joins two strings. A template string such as `` `${a} and ${b}` `` joins any values.

### Map

Choose a map when each key should have one current value. Calling `set` twice with the same key replaces the first value. Use `has` if only membership matters, or `get` when you need the value. A missing key gives `null`, so `??` can supply a default without replacing a stored zero.

```gale
export function main(): void {
  let ages = new Map<string, int>()
  ages.set("ada", 36)
  assert((ages.get("ada") ?? 0) == 36)
}
```

| Member | What it does |
|---|---|
| `set(key, value)` | Adds an entry, or changes the value of a key that exists (`inout`) |
| `get(key): V \| null` | The value for a key |
| `has(key): bool` | True for a key with an entry |
| `remove(key): bool` | Removes the entry. The result is false for a key without an entry (`inout`) |
| `size(): int` | The number of entries |
| `keys(): K[]`, `values(): V[]` | The keys or the values. The order is the insertion order. A removal changes the order |

A key can be any type that `==` can compare: numbers, strings, booleans, and arrays, structs and unions of these.

## std/bytes

Gale strings are length-delimited bytes. `std/bytes.fromByte(value: int)` asserts 0–255. `fromBytes(data: u8[]): string` and `toBytes(data: string): u8[]` copy arbitrary data, preserving embedded zeroes and invalid UTF-8. No terminal or file handles are involved.

## std/utf8

`std/utf8.encode(value: int): string | null` encodes one Unicode scalar. `decodeAt(data: string, offset: int): Scalar | null` returns `{ value: int, size: int }` at a **byte** offset. Advance by `size`. Invalid offsets, overlong or truncated encodings, surrogates and out-of-range values give `null`. This is not grapheme segmentation.

## std/io

| Name | What it does |
|---|---|
| `print(value)` | Prints a value and a line break to standard output |
| `eprint(value)` | Prints a value and a line break to standard error |
| `readLine(): string \| null` | Reads one line from standard input. Returns `null` at the end |
| `readFile(path): string throws IoError` | Reads a whole file |
| `writeFile(path, text): void throws IoError` | Writes a whole file |
| `IoError` | `{ message: string }` |

`print` shows strings as they are. Inside arrays and objects, strings get quotes: `["a", "b"]`. Whole-valued floats print without a trailing `.0`: `10.0` prints as `10`, and `2.5` prints as `2.5`.

## std/command

`run(argv: string[], seconds: int, overrideEnv: string): CommandResult throws CommandError` executes an absolute program path followed by literal arguments. There is no shell or `PATH` search. Use `""` to inherit the environment or one `KEY=value` to override a variable. Input is closed via `/dev/null`. This is not a sandbox. Foreground POSIX use only: temporary signal handlers are process-wide. The caller must authorize effects before launching anything.

`code` is the child exit status or 128 plus its signal. `timedOut` and `interrupted` distinguish a deadline (code 124) or foreground interrupt (130) from a child returning those numbers normally. The timeout must be 1–600 seconds. Invalid arguments, launch failures, capture failures and exceeding 64 MiB throw `CommandError`. There is no automatic retry. The process group is stopped on cancellation and the leader reaped.

`output` is merged stdout and stderr stored as bytes in a string, not sanitized terminal text. If `omitted` is positive it contains the first and last 15,000 bytes; decode each half independently. Presentation, terminal escape filtering and clipping notices are caller policy.

```gale
import { run, CommandError } from "std/command"
import { print } from "std/io"
export function main(): void throws CommandError {
  const result = try run(["/bin/echo", "$HOME stays literal"], 5, "")
  print(result.code)
}
```

Migration from the experimental API: use `std/fs.cwd()` instead of `workingDirectory()`. If an authorized script is actually required, pass `["/bin/bash", "-c", "--", script]` explicitly instead of `bash(script, ...)`. Escape previews and ask for consent in the application, not in the process launcher.

### Duplex child processes

For a long-running, nonterminal protocol, use `spawnChild(options): Child throws ChildError`. `childOptions(executable, args)` takes an absolute executable path and literal arguments, without a shell or PATH lookup. Set `cwd` to an absolute directory (empty inherits), `env` to an array of `NAME=value` overrides or bare names to remove, and `clean` to true to skip inheriting the environment. The launcher does not set `TERM`. Stderr is inherited, never mixed into stdout.

```gl
import { childOptions, spawnChild, ChildError } from "std/command"

export function main(): void throws ChildError {
  const child = try spawnChild(childOptions("/bin/cat", []))
  try child.writeAll("hello\n")
  try child.closeInput()
  let reply = ""
  while (true) {
    const chunk = try child.read(4096)
    if (chunk == null) break
    reply += chunk
  }
  assert(reply == "hello\n" && (try child.wait()).code == 0)
  child.close()
}
```

- `read(limit)` returns a binary string of up to `limit` bytes (1–1048576) or `null` at EOF. Chunks need not align with messages. `writeAll(data)` sends all bytes or throws with `written` indicating progress. `closeInput()` sends EOF without closing stdout. For large exchanges read and write concurrently to avoid backpressure deadlocks. Copies share one reader and one writer; overlapping operations in the same direction can fail with `busy`.
- `pid()`, `signal(sig)`, `signalGroup(sig)`, `poll()` and `wait()` control the child. `poll()` returns `null` while running; `wait()` returns a cached `ChildExit` with `code` or `signal`. Drain stdout before waiting. `close()` force-stops a running child group, reaps the leader and releases descriptors. Close explicitly on error or cancellation.
- `readCancellable(limit, ms, token)`, `writeAllCancellable(data, ms, token)` and `waitCancellable(ms, token)` accept a millisecond timeout (zero disables) and a `std/task` cancellation token. `ChildError.kind` distinguishes `timeout`, `cancelled`, `busy`, `closed`, `exited`, `invalid` and `os`. Cancelling an operation does not kill the process. See the [duplex tests](../tests/run/child.gl).

## std/path

`join(dir, name)`, `parent(path)` and `basename(path)` manipulate POSIX paths without filesystem access. An absolute name replaces the directory. A trailing slash means an empty basename. There is no symlink resolution, `..` removal or security check. `parent("file")` is `"."`; `parent("/")` is `"/"`.

## std/time

`nanos()` and `millis()` measure monotonic time since startup, not calendar time. `sleepMs(ms)` waits on the current thread; nonpositive durations return immediately. `std/process.clock` and `std/task.sleep` keep their millisecond interfaces.

## std/fs

`linkMode(path)` returns the POSIX mode (file type and permissions) without following the last symlink, or `null` on failure. It does not lock the file.

`cwd()`, `randomUUID()` and `modified(path)` return strings, empty on failure. `readOptional(path)` returns `{ data, missing, error }`; `readDir(path)` returns `{ names, missing, error }`. `mkdirs(path)`, `chdir(path)`, `removeFile(path)`, `writeAtomic(path, data)` and `lockFile(path)` return an empty string on success or an error message. Atomic writes use a private temporary file and rename. Use a dedicated lock path only once per process: POSIX locks are released by closing any descriptor for the same inode. Contention returns `"busy"`.

## std/terminal

`isInteractive()` checks both standard input and standard output. `discardPendingInput()` succeeds only when standard error is a TTY and standard input is canonical, foreground and successfully flushed. It does not confer permission. `writeText(text)` writes without a newline and flushes, filtering controls on a terminal and preserving bytes on a pipe. `writeDiagnostic(text)` always filters controls and flushes standard error.

For simple line input use `std/io.readLine()`. For raw input, one foreground owner calls `beginSession(reset)` with a trusted 1–512 byte terminal restoration sequence, checks the boolean result of `rawMode(true)`, and uses `readByte(timeoutMs)` (0–255, -2 on timeout, -1 on EOF/error, negative timeout waits). `rawMode(false)` restores settings and discards queued input. `endSession()` restores settings and writes the reset sequence. Normal process exit and INT, HUP, TERM and QUIT have fallback restoration; uncatchable signals do not. Do not mix buffered line input with byte reads or change the terminal from multiple tasks.

`columns()` and `rows()` return the output terminal dimensions or zero. `displayWidth(text)` estimates cells using host character widths, not grapheme clusters. `plain(text)` filters controls and bidi overrides, drops carriage returns, preserves line feeds and expands tabs. `escape()` returns ESC. `writeRaw(text)` writes bytes to stdout without filtering: **only for trusted sequences**. Layout, editing, approval and selection belong in the application.

## std/pty

Use `ptyOptions(executable, args)` and `spawnPty(options): Pty throws PtyError` to run an explicitly selected executable in a new Unix controlling terminal. `Pty` copies share one master and one cached exit status. Read and write binary strings or byte arrays, resize, send controls and signals, drain until EOF, wait and close. Cancellation stops an operation, **not** the child. For host raw mode use `std/terminal`; for bounded foreground capture use `std/command`.

See [exact signatures, launch and shutdown rules, platforms and four examples](pty.md) and the [application integration guide](pty.md#downstream-integration-guide).

## std/net

`listen(address)` binds a TCP listener and `localAddress(listener)` reports the bound address. Use `127.0.0.1:0` for an ephemeral local port. Only numeric `IP:port` or `[IPv6]:port` addresses are accepted. `connect(address, timeoutMs)` and `accept(listener, timeoutMs)` return a `TcpStream`. They block up to the requested timeout (1–2147483647 ms), also used for subsequent socket reads and writes. A `NetError` has `operation`, `message` and `timedOut`. No automatic retries, DNS resolution, TLS or framing.

`read(stream, limit)` reads 1–16777216 bytes at most. A short read is data; `null` means orderly EOF. `writeAll(stream, data)` sends bytes until complete or throws. A failure can follow a partial write; timeouts apply per socket operation, not the entire transfer. `finish(stream)` shuts down the write half so the peer can see EOF before sending a reply. Copies share the socket; the last owner closes it. See [the binary echo test](../tests/run/net.gl).

`localEndpoint(stream)` returns the local IP and port. `disconnected(stream)` peeks without consuming data and reports EOF (including peer write half-close) or an error, not a guarantee of liveness. `acceptWithTimeout(listener, waitMs, ioMs)` separates the accept wait from socket timeouts. `readTimeout(stream, limit, timeoutMs)` and `writeAllTimeout(stream, data, timeoutMs)` bound a single read or a whole write without changing the socket timeout. `readCancellable(stream, limit, timeoutMs, stop)` and `writeAllCancellable(stream, data, timeoutMs, stop)` also check a `std/task` cancellation token before I/O and between waits of at most 100 ms. Cancellation does not close the socket. It throws a read or write error (`message: "cancelled"`, `timedOut: false`). Both timeout and cancellation can follow a partial write; do not replay the buffer.

## std/server

```gl
import { serve, response, matchPath, pathParam } from "std/server"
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

`serve(address, handler)` binds a numeric TCP address and runs a fixed pool of concurrent workers. `handler: (Request) => Response` must synchronize shared mutable state. `Request` has `method`, raw `path`, raw `query` without `?`, `headers: string[]`, binary-safe `body`, `token: CancellationToken` and `disconnected(): bool` (a best-effort cancellation or EOF/error signal). Don't retain the request beyond the transaction. `header(req, name)` is case-insensitive. `param(req.query, name)` reads the first matching form field with `=` (percent escapes and `+` as space). `matchPath(pattern, path)` matches whole segments; `pathParam(pattern, path, name)` extracts a `:name`. Path escapes decode once, preserving `+`; encoded separators, controls and dot segments don't match. Missing or invalid lookups return `""`.

`response(status, mime, body)` creates a buffered reply. Set `headers` to additional `Name: value` lines; framing and content type belong to the server. Invalid response metadata becomes 500. `sse(run: (Sink) => void)` starts a close-delimited event stream. Inside the callback use `event(sink, id, data)` (each line becomes a `data:` field) and `heartbeat(sink)`; stop on false (write failure, cancellation, or CR/LF/NUL in the ID). Supply UTF-8 text. The callback holds one worker until it returns. HEAD skips the callback and all body bytes.

`serveOne(stream, handler)` handles one accepted connection. For graceful shutdown use `serveUntil(listener, handler, stop)` or `serveWith(listener, handler, stop, options)` with a `std/task` cancellation token and a `std/net` listener. Call `cancel(stop)` from another task, wait for the serve call to return, then release or reuse the listener. Accept, request reads and response writes check for shutdown between waits of at most 100 ms. Cancellation can truncate a reply. All four entry points return `void throws NetError`. See [loopback tests](../tests/run/server.gl).

**Cancellation is cooperative.** Pass `req.token` to blocking operations such as `readCancellable`, `writeAllCancellable`, `std/http.sendCancellable` or `std/command.runCancellable`. Each request gets a fresh token, also available to SSE callbacks via the captured request. One monitor task per pool checks active handlers and streams about every 50 ms. It signals their tokens on shutdown, observed peer EOF/error or the optional handler deadline. `req.disconnected()` checks these conditions directly. A peer write half-close also counts as EOF, even if the client can still read the reply. `serveOne` has no background monitor; call `req.disconnected()` to probe for peer closure there.

Shutdown waits for handlers and stream callbacks to return. It cannot forcibly stop application code, interrupt a plain `Channel.receive()` or undo effects. Check `req.disconnected()` in long loops, bound waits on application resources and return when `sink.send` fails. After the transaction the token is cancelled, `disconnected()` returns true and `sink.send` returns false; retaining these callbacks does not hold the socket open.

The pool handles at most `workers` connections concurrently, including long-lived streams. When all workers are busy, new connections wait in the OS listen backlog or fail. There is no task or application queue per waiting connection. Prefer a long-lived pool over repeated starts: the runtime joins spawned threads at program exit. Budget memory for concurrent buffered bodies, temporary copies and application responses; `bodyLimit` bounds each request, not total memory. See the [concurrent load and cancellation test](../tests/run/server_lifecycle.gl).

Start with `serverOptions(): ServerOptions`:

- `workers: 16` (1–128), `bodyLimit: 1048576` (0–16 MiB), `timeoutMs: 10000` (1–2147483647) for the complete request and separately for each output write. The server accepts one origin-form HTTP/1.1 request per connection, up to 16 KiB including request line and 100 ASCII fields, at most 65536 body fragments. No TLS, keep-alive or pipelining.
- Use `Content-Length` or `Transfer-Encoding: chunked`, never both. Chunk sizes are 1–16 hex digits; CRLF framing and a final zero chunk with an empty trailer section are required. The server buffers the decoded bytes under the same body limit and deadline before dispatch. Duplicate fields, other transfer codings, chunk extensions, trailers and upgrades are rejected. `Expect: 100-continue` is supported after header checks; other expectations return 417.
- `handlerTimeoutMs: 0` disables the handler deadline. Set 1–2147483647 ms to signal cancellation after that long, including streaming callbacks. If the handler returns after its deadline the server replies 503; an already started stream cannot change status and subsequent sends fail. This does not impose a hard limit on noncooperative code.
- `hosts: []` permits only the actual destination IP and port (also `localhost` for loopback). `origins: []` checks a supplied Origin against `http://` plus the validated Host. Nonempty lists **replace** the respective defaults with exact case-insensitive entries, e.g. `["api.example.org"]` and `["https://app.example.org"]`. Forwarding headers are not trusted. `cors: false` by default; true emits noncredentialed CORS for allowed origins and answers preflight for Content-Type, Authorization and Last-Event-ID.
- Host/Origin checks are not authentication. Nonbrowser requests without Origin are allowed. Bind loopback by default; use a trusted TLS proxy for external access, validate authorization in handlers, and don't mutate state on GET.

## std/http

`send(request: HttpRequest): HttpResponse throws HttpError` takes `{ method, url, headers: string[], body, timeoutSeconds }`. Use `GET`, `HEAD`, `POST`, `PUT`, `PATCH`, `DELETE` or `OPTIONS`; GET and HEAD require an empty body. Transport and input errors throw `{ message }`; HTTP statuses, including 4xx and 5xx, are ordinary responses. See [the loopback example](../tests/run/http_loopback.gl).

`post(url: string, body: string, headers: string[]): HttpResponse` sends a blocking HTTP or HTTPS request. Pass each header as one line, such as `"Content-Type: application/json"`. Redirects are not followed. `status` is the HTTP status and `body` contains up to 16 MiB. On transport failure, including an oversized response, `status` is zero and `body` describes the error. `postTimeout(url, body, headers, seconds)` overrides the default 600-second deadline. Connection setup has a separate 15-second cap. The Gale HTTP/1.1 transport connects directly. It uses Security and CoreFoundation on macOS, OpenSSL on Linux. It verifies the certificate and server identity and never replays a failed request.

- `stream(request)` and `streamCancellable(request, token)` return `{ status, headers, body }` after final headers. Use [responseHeader and responseHeaders](http.md) for case-insensitive lookup. `readChunk(body)` yields up to 16 KiB of bytes at a time, **not** a guaranteed text boundary. Only `null` means a complete response. The total response limit is still 16 MiB. A later failure invalidates provisional results.
- For a chunked upload, pass an empty body to `beginUpload(request, token)`, then call `writeChunk(upload, data)` and `finishUpload(upload)`. Read the returned response as above. `abortStream(handle)` discards the connection. Dropping the last handle has the same effect.
- The deadline includes all operations and time between them. Use `cancel(token)` from another task to interrupt a blocked call. `sendCancellable(request, token)` is the buffered equivalent.
- `httpClient()` opts into sequential reuse for a single origin. Pass it first to `streamWith`, `sendWith` or `beginUploadWith`, followed by the request and token. Copies share one client. Finish reading before another request. Only complete responses can leave an idle connection, for at most 16 requests and 15 seconds of idle time checked on checkout. Use `closeClient(client)` when idle. See [streaming](../tests/run/http_streaming.gl) and [reuse](../tests/run/http_reuse.gl).

## std/rpc

Use a typed procedure when a client and a server need to agree on inputs, results and errors. A router collects those procedures and can expose REST routes or event subscriptions. Define the contract once and reuse it in `std/rpcClient`. See [procedures, middleware, routers and subscriptions](rpc.md).

## std/codec

`codec<T>()` packages an encoder, a decoder and a JSON Schema for one type. Use `refine` to check application rules after decoding. Its validation function returns an empty string on success or a message explaining the failure. See [schema validation](handbook.md#validating-application-rules) and [supported types](codecs.md).

## std/reflect

`typeName<T>()` reports the type name and `fieldNames<T>()` lists record fields in declaration order. These facts come from the compiler, not from a runtime registry. Use them to label generic output or inspect a record definition. See [typed JSON and reflection](handbook.md#typed-json-and-reflection).

## std/rpcDocs

Call `openapi(router)` for an OpenAPI 3.1 document or `typescript(router)` for a client module. Both return strings without starting the server. Generate them after registering all routes. See [generating API descriptions and clients](rpcDocs.md).

## std/assets

Run `glc embed public src/site.gl` to package public files in a Gale module. Import its `assets` and pass them to `serveAssets` in your request handler. Rebuild the module after changing a file. See [serving static assets](assets.md) for path handling and development mode.

## std/rpcClient

Use the same `Contract<I, O>` from `std/rpc` on both sides. `client(baseUrl)`
creates a `Client` with empty `headers`, a fresh cancellation `token` and
`timeoutSeconds: 600`. Set the timeout for the whole exchange, including any
streaming. Copies share the token: `cancel(c.token)` from another task
interrupts pending HTTP operations. Use a fresh token after cancellation.

```gl
import { client, call, subscribe } from "std/rpcClient"

// Given contracts lookup and updates, an input and a Feed for updates:
let c = client("https://api.example.org")
c.headers = ["Authorization: Bearer " + accessToken]
const result = call(c, lookup, input)
const fault = subscribe(c, updates, input, "", feed)
```

Both calls POST the input codec's JSON directly to `/rpc/<route.name>`,
independent of REST mappings. `call(c, contract, input): Result<O>` decodes
successful responses with the output codec. `subscribe(c, contract, input,
lastEventId, feed): Fault | null` sends `Last-Event-ID` when nonempty and reads
SSE incrementally. It invokes `feed.send(id, value)` for each decoded event and
`feed.heartbeat()` for `: keep-alive`. Callbacks run synchronously. Returning
false closes just that stream. Both early stop and clean EOF return null.
There is no automatic retry; save the last processed ID to resume explicitly.

Non-2xx replies carry a JSON `Fault` (`status`, `code`, `message`). An invalid
fault body yields code `http` with the HTTP status. Local faults have status
zero: `transport` for HTTP errors, `cancelled` for token cancellation and
`decode` for invalid output or malformed/incomplete events. A stream can fail
after delivering events. The size and deadline limits of `std/http` apply.

## std/json

[Typed JSON](codecs.md): `stringify(value)`, `decode<T>(source): T throws JsonError` and `schema<T>()` derive directly from concrete types.

`parse(source): Document throws JsonError` validates once. Errors have `message` and a byte `offset`. Use `doc.get(pointer)` for a subtree, `doc.string(pointer)` for a decoded string or `doc.raw(pointer)` for re-encoded JSON. A JSON `null` is a document whose raw text is `"null"`; only a missing target returns Gale `null` from `get`. The empty pointer selects the root. For example, `(try parse(source)).string("/items/0/name")` looks up the first item's name. See [document tests](../tests/run/json_document.gl).

`quote(value)` encodes one JSON string. The compatibility helpers `getString(source, pointer)` and `getRaw(source, pointer)` parse on every call. `getString` returns `null` for a non-string, absence or invalid input. `getRaw` returns `""` for absence or invalid input. All parsing and serialization are Gale code.

## std/math

`PI` and `E`, and these functions on `float`: `sqrt`, `sin`, `cos`, `tan`, `atan2`, `exp`, `log`, `pow`, `floor`, `ceil`, `round`, `abs`. Import each one by name, for example `import { sqrt, PI } from "std/math"`. Backends use machine instructions or the system math library.

`wrappingMul64(a, b)` returns the low 64 bits of a `u64` product and `xor64(a, b)` returns the bitwise exclusive-or. Normal integer multiplication remains checked.

## std/memory

`sizeOf<T>()`, `alignOf<T>()` and `bitCast<From, To>(value)` are safe. The cast reinterprets equal-width numeric representations. Use `T[N]` and `type Name = extern "C" { ... }` for inline values with natural padding, up to 65,536 bytes. Pass native records by pointer, not by value. Do not transmit uninitialized padding.

Inside `unsafe`, `zeroed<T>()` initializes a native aggregate. `addressOf(&value)`, `address(p)`, `pointer<T>(addr)`, `offset(p, count)`, `load(p)` and `store(p, value)` require live, aligned storage. An offset counts elements. `store` does not release old contents. `bytesAddress(s)` borrows bytes; do not retain that address after the string dies or mutate its contents. `loadByte`, `storeByte`, `loadInt` and `storeInt` operate at integer addresses.

`staticWord()` gives each source site one shared zero-initialized word. Atomic load, store, add and compare-and-swap (`atomicLoad`, `atomicStore`, `atomicAdd`, `atomicCAS`) require 8-byte alignment and provide sequential consistency. Add and CAS return the old word. `functionAddress` is for named, non-generic native callbacks, not closures. `invoke` expects a callback taking one `int` and returning `void`. See the [arena example](../tests/run/inline_layout.gl), [atomics test](../tests/run/memory_atomic.gl) and [declarations](../std/memory.gl).

## std/process

| Name | What it does |
|---|---|
| `executablePath(): string` | Canonical path of this program or an empty string if unavailable |
| `args(): string[]` | The command-line arguments, without the program name |
| `exit(code)` | Stops the program with an exit code |
| `env(name): string \| null` | The value of an environment variable |
| `clock(): int` | Milliseconds from the start of the program |

## std/pool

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

| Member | What it does |
|---|---|
| `add(value): Handle<T>` | Adds an item (`inout`) |
| `pool[handle]` | The item. A removed item stops the program |
| `get(handle): T \| null` | The item, or `null` for a removed item |
| `has(handle): bool` | True for a handle to an item that exists |
| `remove(handle): bool` | Removes the item. Old handles become invalid (`inout`) |
| `size(): int` | The number of items |

## std/durable

[Five-minute quickstart and recovery guarantees](durable.md) · [Runnable example](examples/durable.gl)

`open(adapter)` creates a workflow store with a [pluggable journal](durable.md#implementing-an-adapter). `durableWorkflow(name, version, callback)` registers a workflow; `start(id, input)` creates or recovers its run. Use `openRun`, `driveUntilIdle` or `serve` on the store. A `Run` journals `step`, `effect`, `sleep` and `waitFor`; a `Handle` supports `status`, `result`, `history`, `signal` and `cancel`. Use `step` only for repeatable work. For external effects choose `withIdempotencyKey` or `stopIfUncertain` explicitly. This does not guarantee exactly-once delivery.

Drivers are serial unless you use `driveUntilIdleWith(limit)` or `serveWith(stop, limit)` (1–64). `handle.cancel()` persists a stop and signals `run.cancellationToken()`; stopping a driver just drains it. `stepWithRetry` and `effectWithRetry` accept a `retry(n)` policy and classified failures. Use `snapshot`, `operations`, `cancellationRequested`, `uncertainEffect`, `resolve` and `resolutions` for inspection and reconciliation. See [recovery rules and examples](durable.md#driving-independent-runs).

## std/durable/adapters/sqlite

`sqlite(path)` initializes a persistent SQLite journal and returns an `Adapter`. Use `open(try sqlite("work.db"))`. Importing the core alone does not link SQLite. [Stop old clients and back up format-1 journals before opening them](durable.md#sqlite-storage-and-migration).

## std/task

`spawn(f)` runs a function on a new thread. The function gets copies of the values it uses. At its end, the program waits for all tasks.

`withWorkers(count, worker, supervise)` starts a scoped group with worker indices 0 through `count - 1`. It runs `supervise()` on the caller and joins all workers before returning `true`. Invalid counts or thread creation failure return `false` without running either callback. Arrange for all workers to exit; joining does not cancel them.

`cancellationToken()` creates a `CancellationToken`. Copies share a one-way flag. `cancel(token)` requests cancellation, even if called multiple times. `isCancelled(token)` checks the flag. Cancellation is cooperative: check it in long-running loops or pass the token to `std/command.runCancellable(argv, seconds, overrideEnv, token)` or `std/http.sendCancellable(request, token)`. A pre-cancelled token prevents launch or transfer. An interrupted command uses the normal interrupt cleanup and result (code 130). When the HTTP request notices cancellation it throws `HttpError` with `message: "cancelled"`. A blocking system call can delay this check. Cancellation does not undo effects. Use a new token for independent work.

`Channel<T>` sends values between tasks. Copies of a channel use the same queue.

| Member | What it does |
|---|---|
| `new Channel<T>()` | A new channel |
| `send(value)` | Puts a value in the queue |
| `receive(): T` | Waits for the next value |
| `tryReceive(): T \| null` | The next value, or `null` for an empty queue |
| `sender()` | A copy of the channel to give to a task |

`Mutex<T>` holds a value that one task at a time can change. Copies of a mutex use the same value. `lock(f)` runs `f` with `inout` access to the value and returns what `f` returns.

```gale
import { Mutex } from "std/task"

export function main(): void {
  const counter = new Mutex(0)
  counter.lock((inout c) => { c += 1 })
  assert(counter.lock((inout c) => c) == 1)
}
```

`sleep(ms)` waits for a number of milliseconds.

## std/shared

`Shared<T>` gives a value many owners. The value cannot change through a `Shared`. To share a value that changes, put a `Mutex` inside.

| Member | What it does |
|---|---|
| `Shared.of(value)` | A new shared value |
| `clone()` | Another owner of the same value |
| `get(): T` | A copy of the value |

Methods of the value inside also work on the `Shared` directly, for example `shared.lock(f)` for a `Shared<Mutex<T>>`.
