# JSON from Gale types

A checked Gale type is the wire definition. No generated files, handwritten
field lists, build scripts, runtime type registry or registration calls are
needed. The following is a complete program:

```gl
import { stringify, decode, schema, JsonError } from "std/json"
import { codec, refine } from "std/codec"
import { fieldNames, typeName } from "std/reflect"
import { print } from "std/io"

type Line = { item: string, count: int }
type Order<T> = { lines: T[], note: string | null }

export function main(): void throws JsonError {
  const value: Order<Line> = { lines: [{ item: "tea", count: 2 }], note: null }
  const text = stringify(value)
  const copy = try decode<Order<Line>>(text)
  print(copy.lines[0].item)
  print(schema<Order<Line>>())
  assert(fieldNames<Order<Line>>().join(",") == "lines,note")
  assert(typeName<Order<Line>>() == "Order<Line>")

  const orders = refine(codec<Order<Line>>(), order =>
    order.lines.length == 0 ? "$.lines: expected at least one line" : "")
  assert(orders.decode(text).error == "")
}
```

Run with `glc run main.gl`. `stringify(value)` infers the type from its
argument. An explicit `stringify<Order<Line>>(...)` can also give an object
literal its type. `decode<T>(text)` throws `JsonError` for invalid JSON or a
shape mismatch. Syntax errors include the original byte offset. Validation
errors use offset 0 and a path such as `$.lines[0].count: expected integer`.
`schema<T>()` returns a self-contained JSON Schema as a string.

## What gets derived

- Supported types include `string`, `bool`, `int`, `float`, user records,
  nested records, aliases, concrete generic instantiations, arrays and nullable
  values. Types can be local to the module or imported. Record fields are
  written in resolved field order. Each field is required, even if nullable.
  Unknown fields, duplicates, missing keys and scalar coercions are rejected.
  For `int` use signed 64-bit integer tokens, not `1e0` or `1.0`. Use finite
  floats and UTF-8 strings; JSON has no NaN/Infinity, and `std/json.quote`
  replaces malformed UTF-8. JavaScript clients should use strings for IDs
  outside the exact `number` range.
- String-literal enums (`"open" | "closed"`) and records discriminated by
  distinct literal strings on a common field (`{ kind: "add", qty: int } |
  { kind: "stop", reason: string }`) produce `anyOf` with literal `const`
  schemas. Dispatch checks the tag before decoding the selected payload.
  Use non-control characters in tags.
- Unions of distinct JSON kinds such as `string | int | bool | Line[]`
  use the value directly. A wrong kind fails at the union path. For
  overlapping kinds (two record shapes without a common tag, two arrays,
  `int | float`, `string | "special"`, etc.), non-null alternatives use
  `{"variant":"0","value":...}`. `variant` is the **string** form of the
  zero-based index in the resolved union. Null remains JSON `null`. This
  avoids guessing the variant from e.g. an empty array or the spelling of
  a number. Inspect `schema<T>()` for the tags: declared unions preserve
  declaration order, anonymous unions can be reordered by the checker.
  Changing union order can be a wire change. Prefer explicit literal tags
  for stable public APIs. Unknown tags, extra keys and wrong payloads fail.
- Derive from data, not behavior. Functions, handles, pointers, framework
  internals and other integer widths require an explicit representation.
  Shape traversal is capped at 64 levels, 4096 distinct types and a 1 MiB
  schema per derivation. Avoid very deep nesting: the JSON parser
  independently limits container depth.

## Recursive data and generic code

```gl
type Tree<T> = { data: T, children: Tree<T>[] }

function copy<T>(value: T): T throws JsonError {
  return try decode<T>(stringify(value))
}

function treeCodec<T>(): Codec<Tree<T>> { return codec<Tree<T>>() }
```

With `Codec` imported from `std/codec`, these functions work without a
codec parameter. For example, `treeCodec<int>()` accepts
`{"data":1,"children":[{"data":2,"children":[]}]}`. Recursive records and
unions, including mutually recursive types, must have finite in-memory
layouts (use an array on each cycle). Each recursive reference reuses the
same reader and writer. The schema keeps root properties inline and points
back to local `$defs` via `$ref`. The RPC generators turn these into OpenAPI
components and TypeScript aliases. A shape that grows a *new* type at every
step, e.g. `children: Tree<T[]>[]`, does not form a finite graph.

The checker follows concrete instantiations through generic calls,
substitutes resolved fields and variants, and checks private in-memory Gale
helpers once per concrete derivation. Both backends use these helpers. A
bad instantiation is diagnosed at the concrete call, with the unsupported
field path. An unused open function needs no codec. You can still pass a
`Codec<T>` explicitly to override the representation. Reflection in
`std/reflect` is limited to compile-time `typeName<T>()` and record
`fieldNames<T>()`; there is no dynamic access to untyped memory.
See [generic and recursive examples](../tests/run/derive_shapes.gl).

## Custom validation and RPC

`codec<T>()` yields an ordinary `Codec<T>` with `encode: (T) => string`,
`decode: (string) => Decoded<T>` and `schema: string`. `Decoded<T>` contains
`value: T | null` and `error: string`. The empty error means success. Use a
non-null record at the root of an RPC contract; use `std/json.decode` for
nullable top-level JSON. `refine(codec, validate)` runs after successful
parsing. Return `""` to accept or a **public** message to reject. This adds a
runtime check but does not alter `encode` or the schema.

`typed<Input, Output>(route("name"))` from `std/rpc` derives both codecs.
Use `contract(route("name"), customInput, codec<Output>())` when one side
needs refinement or a custom wire format. The same codecs drive dispatch,
server-side invocation, [OpenAPI and TypeScript](rpcDocs.md). See the
[round-trip and RPC example](../tests/run/derive_json.gl).

Earlier `glc codecs models.gl > bindings.gl` applications can still use
that command to produce named factories for exported records. It is not a
prerequisite. New projects can call `codec<Model>()` directly, with no
regeneration step when a model changes.

## Structural validation and portability

`validate(codec<T>(), source)` accepts JSON text, not a JavaScript object. It returns `Validation<T>` with either a typed `value` and no issues, or a single `Issue`. Check `issues.length`: null may itself be a valid output. The issue's `path` is an ordered array of property names and zero-based indices, not a formatted string. For example, `schema.invalid` at `["lines",2,"count"]` identifies the third line. `schema.missing`, `schema.null`, `schema.malformed`, `schema.range`, `schema.unknown`, `schema.limit` and `schema.unsupported` distinguish common failures. The compatibility decoder retains its own error text. Do not use that text as an error code.

Validation caps input at 1 MiB and 64 nested containers before invoking the decoder. On failure it inspects the compiler-derived schema with a separate depth and visit budget. A custom decoder is application code: it must bound its own work. `refine` does not transmit its callback to the client. Keep business rules and effectful checks at the server; use only safe public error messages on an RPC input codec.

`codec<T>().schema` describes the structural wire type using JSON Schema draft 2020-12. `std/rpcDocs.openapi` embeds the corresponding representation in OpenAPI 3.1 and rewrites recursive references. The TypeScript generator emits synchronous Standard Schema v1 validators in `schemas[procedureName].input` and `.output`. They validate already parsed values, return the original value on success, and reject unsupported keywords rather than ignoring constraints. There is no runtime JavaScript dependency in a native application. The optional typed client generator owns the adapter so the wire schema, types and validator are generated together.

The JavaScript adapter accepts safe integers only; Gale can additionally decode integers through the signed 64-bit limits. JavaScript numbers do not preserve JSON token spelling, duplicate object keys or the distinction between `2` and `2.0`. A custom codec may transform input or enforce rules not represented by its structural schema. Neither a server callback nor an arbitrary transformation is portable; the generated validator makes no such guarantee. Test those rules independently. Run `sh tests/schema/check.sh` to check the shared order and tagged union fixtures with both Gale and an independent Standard Schema consumer.

`describe<T>()` returns a `Schema<T>` with a native `binding`. `exportSchema(shape)` returns JSON Schema or throws an `Issue`. `integerRange(1, 3)` uses the existing refinement mechanism and emits matching minimum and maximum constraints. Wrap custom transformations and runtime-only refinements with `runtimeSchema(binding)`; export then fails with `schema.unsupported`. Do not set `portable` by hand. The legacy `Codec.schema` and RPC contract describe the **wire** shape only, not arbitrary decoder behavior. `std/rpc` no longer returns raw decoder messages to remote callers. Use a declared fault for any application-specific public message.

The shared fixtures cover an identity conversion, a local transformation rejected at export, and a changed field checked against the native contract, OpenAPI, TypeScript types and executable validator. The adapter is generated inline to avoid package installation or a native JS dependency. The trade-off is maintaining a second traversal for a deliberately limited dialect. Test every new portable keyword on both sides before advertising it. Validation checks parsed JS values synchronously, not JSON parsing, transport limits or business rules. The JS walk caps visits at 65,536 and depth at 64; strings are limited to 1,048,576 UTF-16 code units. Enforce a byte limit before parsing on the JS transport as well.
