# Generate OpenAPI and TypeScript from a router

`std/rpcDocs` reads metadata and codec schemas from a `std/rpc` router. Neither generator calls a handler or starts the server. Both return strings; for example, run this from a build script after mounting all the routes:

```gl
import { Router } from "std/rpc"
import { openapi, typescript } from "std/rpcDocs"
import { writeAtomic } from "std/fs"

function generate(api: Router): void {
  assert(writeAtomic("openapi.json", openapi(api)) == "")
  assert(writeAtomic("client.ts", typescript(api)) == "")
}
```

## `openapi(router: Router): string`

The OpenAPI 3.1 JSON document describes `POST /rpc/<name>` with the full input schema as its JSON body. A REST method and path on the same route add a second operation. For example, `PUT /users/:id` becomes `/users/{id}`. A mapping `{ field: "user", source: "path", key: "id" }` takes `user` out of the REST body and declares an `id` path parameter with the type of `user`. The same rule applies to query and header mappings. If all fields are mapped, the REST operation has no request body. Use unique RPC names and unique REST method/path combinations.

A success response contains the output directly, not a result wrapper. Declared errors are examples grouped by HTTP status, and the default error schema is `Fault`. For subscriptions, the response media type is `text/event-stream`; its `x-event-data-schema` describes the JSON in each event's `data` field. `Last-Event-ID` is an optional request header.

## `typescript(router: Router): string`

The generated module uses Fetch, `TextDecoder`, and async generators. It needs no runtime package. It always calls the canonical RPC path, even for routes with REST bindings. Use the full, dotted procedure name as a key. For example, given a `users.save` procedure and a `users.watch` subscription:

```ts
import { createClient } from './client';

const api = createClient(''); // Same origin; or pass the server base URL.
const saved = await api['users.save']({ id: 7, name: 'Ada' });
const controller = new AbortController();
for await (const { id, data } of api['users.watch'](
  { id: 7 }, { signal: controller.signal, lastEventId: '41' }
)) {
  console.log(id, data);
  if (id === '45') break;
}
```

The optional second argument accepts `headers`, `signal`, and `lastEventId`. Breaking out of the loop cancels the reader; call `controller.abort()` to interrupt a pending read. There is no automatic reconnect. To resume, pass the last received ID to a new call if the handler supports replay. Non-2xx JSON replies are thrown as `Fault` objects (`status`, `code`, `message`); network, abort, and parse errors propagate separately.

Types follow [derived codec schemas](codecs.md) for records, arrays, scalar types and unions, including explicit variant wrappers for overlapping wire shapes. Recursive `$defs` and `$ref` become local aliases in TypeScript and separately named components per endpoint and direction in OpenAPI. A required nullable field must be supplied, possibly as `null`. Unsupported schemas fall back to `unknown`; the client does not validate response bodies at runtime. Both Gale `int` and `float` become JavaScript `number`. Use strings for IDs beyond the JavaScript safe integer range.

`ApplicationErrors['users.save']` is a union of the declared application
faults, discriminated by literal `code` and `status` (`never` for procedures
without declared faults). JavaScript promises do not type their rejection
channel: narrow caught values before using them. Framework and network
failures are not application faults. The stream reader bounds event data
and unfinished lines at 16 Mi UTF-16 code units and rejects truncated data.
