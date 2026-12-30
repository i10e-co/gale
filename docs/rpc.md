# Native RPC in Gale

The server, codecs, clients, and generators ship with Gale. The design takes
[oRPC's procedures](https://orpc.dev/docs/procedure), shared contracts,
nested routers and adapter separation as inspiration. It isn't oRPC's wire
protocol. There is no TypeScript runtime, registry or reflection requirement:
Gale generates ordinary, checkable codec functions for records. A generic
`Contract<I, O>` pairs two codecs with metadata. A procedure checks the
handler signature **before** converting it to an `Endpoint` so different
procedures can share a router. This boundary matters: using the wrong return
type is a [compile error](../tests/check/reject/rpc_output.gl), but a remote
caller still has to pass runtime validation.

From a checkout, build the matching tools first (`cargo build --locked -p galec
--bins` on Apple silicon; see the [platform notes](../README.md) for LLVM).
Examples below assume `glc` and `galec` from that build are on `PATH`.

## Minimal server

No model generation step is required. The compiler derives both codecs from
`Greeting`. See [JSON from Gale types](codecs.md) for nested and generic types.

```gl
import { typed, route, procedure, router, ok, bearer, dispatch } from "std/rpc"
import { serve } from "std/server"
import { NetError } from "std/net"
import { env } from "std/process"

type Greeting = { message: string }

export function main(): void throws NetError {
  const spec = typed<Greeting, Greeting>(route("hello"))
  const hello = procedure(spec, (ctx, input) => ok(input))
  const api = bearer(router([hello]), env("HELLO_TOKEN") ?? "", "guest")
  try serve("127.0.0.1:8787", req => dispatch(api, req))
}
```

Save as `main.gl`. Run `HELLO_TOKEN=demo galec run main.gl`. A second terminal:

```sh
curl -H 'Authorization: Bearer demo' -H 'Content-Type: application/json' \
  -d '{"message":"hello"}' http://127.0.0.1:8787/rpc/hello
```

The response is the JSON record itself. Try sending a number instead of a
string to see `BAD_INPUT`. Don't use demo credentials in a real app.

## Contract, routing and execution

- Put `spec` in a shared function for contract-first clients; for implementation
  first, pass a named `(Context, Input) => Result<Output>` function to
  `procedure(typed<Input, Output>(route("name")), handler)`. For custom validation use `contract(route("name"), customInput, codec<Output>())` instead.
  Both use the same type checker. The canonical transport is **POST**
  `/rpc/<name>` with an application/json body. Queries and mutations use the
  same call model; expose a safe query via `GET`, a mutation via `POST`,
  `PUT`, `PATCH` or `DELETE` on its REST route. There is no automatic retry.
- `mount(parent, "notes", child)` returns a router with the child names
  prefixed by `notes.`. Use `""` to merge. Mount repeatedly to nest. Explicit
  REST paths are absolute, not rewritten. Use unique dotted identifier names
  and disjoint REST routes. Ambiguous HTTP matches fail closed. A shared client
  contract must use the final dotted name.
- `invoke(api, spec, ctx, input)` calls a unary procedure without an HTTP
  socket. It still runs codecs and middleware and compares inline schema
  strings. Start with `context()`, set `headers` as needed. `Result<O>` has
  `value: O | null` and `error: Fault | null`; construct it with `ok(value)` or
  `fail<O>(fault)`. Use a non-null record at the root. See the
  [direct dispatch tests](../tests/run/rpc.gl) and [native remote client](std.md#stdrpcclient).
- `use(api, (ctx, route, next) => ...)` wraps every current endpoint. The last
  wrapper runs first. Return `reject(publicFault)` to deny access. Otherwise
  copy the context to a local variable, set `principal`, call `next(copy)`
  once, inspect the `Reply`, then return it. The reply for subscriptions is
  created **before** streaming. Use route tags for policy. `bearer` is a
  minimal single-token example; empty secrets deny all. Production services
  need their own identity, authorization, rate limits and TLS boundary.
- Declare public `Fault` records in `route.errors`. Only a matching code
  exposes the corresponding **declared** status and message. Undeclared errors
  and invalid output become generic 500s. Error codes are strings, not a closed
  Gale union. Decode/refinement messages and middleware rejections are public:
  don't include private values. A Gale panic is not a recoverable error.
- `route.timeoutMs` limits cooperative execution, not socket setup or arbitrary
  blocking code. It defaults to zero (no added deadline). `cancelled(ctx)`
  checks the monotonic deadline, cancellation token, peer EOF and shutdown.
  With the pooled server, `ctx.token` is also signalled on observed peer EOF,
  shutdown, transaction completion or `serverOptions().handlerTimeoutMs` expiry.
  Pass it to `readCancellable`, `writeAllCancellable`, `sendCancellable` or
  other interruptible operations. Route deadlines alone are checked by polling.
  Check it while working. Start independent jobs with their **own** lifetime;
  do not capture `ctx`, requests or stream sinks in a background task.

To edit a handler while keeping the live database in a project, see
[native hot reload](hot-reload.md). Changes to existing route metadata are
not replayed; restart the development server to rebuild the router.

## CRUD, REST and generated clients

The [notes example](examples/crud/main.gl) uses a synchronized in-memory map,
a field length refinement, a nested router, bearer middleware, and declared
404/409 errors. Run these commands in `docs/examples/crud`:

```sh
galec build main.gl -o notes
./notes openapi > openapi.json
./notes typescript > client.ts
NOTES_TOKEN=demo ./notes
```

```sh
curl -H 'Authorization: Bearer demo' -H 'Content-Type: application/json' \
  -d '{"text":"hello"}' http://127.0.0.1:8787/v1/notes/7
curl -H 'Authorization: Bearer demo' -H 'Content-Type: application/json' \
  -d '{"id":7}' http://127.0.0.1:8787/rpc/notes.read
```

Use `route.method`, `path`, `description`, `status`, `tags`, and `mappings`.
For example `{ field: "id", source: "path", key: "id" }` fills `id` from
`:id`. Sources `query` and `header` work similarly. Bind required nonempty
scalar fields. Numbers and booleans must be JSON literals. Remaining fields
come from the JSON object body, which can't override mapped fields. RPC calls
always take the entire object; **never** use mapped fields as authentication.
Choose success codes carrying a body (not 204/205). See
[OpenAPI and TypeScript](rpcDocs.md) for the fetch client, typed application
faults, streaming and abort options. Regenerate as part of your build and
check consumer code with a strict TypeScript compiler.

## Streaming and packaging

`subscription(spec, (ctx, input, feed) => ...)` creates an SSE endpoint
(status 200). `feed.send(id, output)` validates, encodes and synchronously
writes one event. Stop on `false`; idle producers should also call
`feed.heartbeat()` periodically and check `cancelled(ctx)`. The framework
doesn't queue events or hold history. Use `ctx.lastEventId` for replay or
resend a current snapshot. Return to close. After headers you can't send a
new HTTP error; model failures in your event type. Each live subscriber uses
one worker, so reserve capacity for other requests. [HTTP server options](std.md#stdserver)
cover limits, explicit binding, CORS, graceful drain and the HTTP/1.1 subset.

See [the reports dashboard](examples/job_app/README.md) for concurrent jobs,
owner isolation, approval revisions, scoped trust, reconnect, React, and
`glc embed` single-binary distribution. [Verify a production React bundle in a browser](examples/job_app/WEB_TEST.md). [Static assets](assets.md) also work
with ordinary non-RPC HTTP handlers. `python3 tests/rpc.py target/debug/galec`
exercises both examples with native binaries and loopback clients. Python is
only a test driver, not part of the executables. See [RPC verification and
loopback benchmarks](rpc-verification.md) for both backends and local results.
