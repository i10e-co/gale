# Streaming response headers in `std/http`

`stream`, `streamCancellable`, `streamWith` and `finishUpload` return a
`StreamingResponse` with `status: int`, `headers: string[]` and `body: HttpStream`.
The final headers are available before the first body read, including on 4xx and
5xx responses. Reading headers does not advance the stream.

```gl
import { stream, responseHeader, responseHeaders, readChunk } from "std/http"

// Inside a function that can throw HttpError:
const response = try stream(request)
const contentType = responseHeader(response, "Content-Type")
const cookies = responseHeaders(response, "Set-Cookie")
while ((try readChunk(response.body)) != null) {}
```

- `responseHeader(response, name)` returns the first matching value or `null`
  if missing. An empty value is `""`.
- `responseHeaders(response, name)` returns all matching values in wire order,
  or `[]` if missing. Both helpers ignore field-name case, trim outer spaces
  and tabs from values, and never split on commas or merge repeated fields.
- `response.headers` preserves each original `Name: value` line without CRLF.
  It excludes interim responses (such as 103 Early Hints) and trailers. These
  lines remain available after the stream closes.

Read through `null` to verify body framing, or use `abortStream(response.body)`
to stop early. Buffered calls still return only `status` and `body`.
See the [streaming loopback test](../tests/run/http_streaming.gl).
