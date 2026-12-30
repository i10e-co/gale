# Check the embedded React application

From the Gale repository root, with current `galec` and `glc` binaries in
`target/debug`:

```sh
node tests/job_web.mjs
```

This optional test uses a recent Node.js compatible with Vite (tested with
Node 26), headless Chrome, and an **existing** `node_modules` containing
React, React DOM, both React type packages, TypeScript and Vite. It defaults
to `../wisp/gui/node_modules` and the standard Google Chrome executable on
macOS. To use different locations:

```sh
GALE_BIN=target/release GUI_MODULES=/path/to/gui/node_modules \
  CHROME=/path/to/chromium node tests/job_web.mjs
```

The check copies dependencies read-only from the supplied directory into a
fresh temporary project. It doesn't install packages, run the GUI project's
scripts, or use your browser profile. It runs `client.gl` to generate a fresh
`client.ts`, type-checks it with `App.tsx` in strict mode, and builds a minimal
React entry point with `NODE_ENV=production`. `glc embed` packs Vite's `dist`
into `site.gl`; `galec build web.gl --release` links the application. The test
starts the executable on an ephemeral loopback port with throwaway tokens.
Chrome talks directly to that executable, not to a proxy or Vite server.

The test drives the rendered forms and buttons and observes `jobs.watch`
responses via a private Chrome DevTools pipe. It checks a rejected token,
live updates for two standalone jobs, trust vs. one-page approval while the
feed is disconnected, snapshot recovery, and denial of the next page. It
opens a session, runs two reports, checks agent and permission details, and
closes the session to cancel both active reports. Finally it switches users,
verifies a clean board and cancels a standalone job. A successful run reports
one passing test. The test stops its own processes and removes its temporary
project and browser profile on completion.
