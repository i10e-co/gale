# Serving static files with `std/assets`

Keep only public content in `public/`. For example, put an `index.html`,
`styles.css`, `app.js`, and `images/logo.png` there. With the Gale tools,
generate a module **before** compiling your app:

```sh
glc embed public src/site.gl
galec build src/main.gl -o app
```

`src/main.gl`:

```gl
import { assets } from "./site"
import { serveAssets } from "std/assets"
import { serve } from "std/server"
import { NetError } from "std/net"

export function main(): void throws NetError {
  const site = assets()
  try serve("127.0.0.1:8080", (req) => serveAssets(req, site, false))
}
```

`app` needs neither the original files nor `site.gl`. Regenerate and rebuild
when content changes. The generator also accepts a single file:

```sh
galec run tools/embed.gl -- public/images/logo.png src/site.gl
```

The single file is served at `/logo.png`. A directory recursively contributes
paths relative to its root (`/images/logo.png` in the first example). The
output directory must already exist outside the input tree. The generator
sorts entries, skips dotfiles and dot directories, rejects symlinks and
special files, and replaces the output atomically. Use a trusted, stable
input tree. Run the tool from the source checkout; it uses the POSIX helpers
in `tools/glc/src/os.gl`.

The generated `assets()` decodes hex literals into length-delimited strings,
including NUL and non-UTF-8 bytes. Call it once at startup: generated source
uses about twice the original file bytes plus one `addEmbedded` call per file.
Requests use the resulting hash table, not a filesystem read or a linear scan.
This approach is intended for static web resources, not large media archives.

## Development and routing

To read changes from disk on every request, import `serveDirectory` from
`std/assets` instead of the generated module and replace the server call with:

```gl
try serve("127.0.0.1:8080", (req) => serveDirectory(req, "public", false))
```

Use this only with a trusted local directory. The handler checks each requested
component for symlinks and non-regular files, but these checks and reads are
not atomic. Neither the generator nor the dev handler is a sandbox.

Both handlers accept GET and HEAD. Set the last argument to `true` for an SPA:
missing extensionless routes such as `/settings` and missing directory indexes
fall back to `/index.html`; a missing `/app.js` still returns 404. Dispatch
API routes before the SPA handler. Requests use absolute URL paths; query
strings are ignored, percent escapes are decoded once, and trailing slashes
select `index.html`. Dot-prefixed components, repeated slashes, backslashes,
encoded slashes, NULs and malformed escapes are rejected before fallback.

Responses use `Cache-Control: no-cache` (store but revalidate) and a weak
content ETag. Matching `If-None-Match` requests get 304 without a body. The
ETag is for cache validation, not integrity checking.

## Direct lookup

- `Asset` has string fields `path`, `mime`, `body` and `etag`.
- `asset(path, body)` constructs a record. `mimeType(path)` recognizes HTML,
  CSS, JavaScript, SVG, fonts, images and other common web formats, defaulting
  to `application/octet-stream`.
- `findAsset(site, path)` looks up a URL in `Map<string, Asset>`, returning
  `Asset | null` without SPA fallback. Keys are decoded, slash-prefixed paths.

Run the handler tests with `galec run tests/run/assets.gl`. To exercise
single-file and folder generation, filesystem serving and running after the
original asset is removed, run `python3 tests/assets.py target/debug/galec`.
