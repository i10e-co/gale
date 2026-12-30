# A background report queue with `std/rpc`

Two users can each run several reports. Each report proposes publishing three
pages. Publishing is **simulated** by incrementing a counter; nothing runs a
shell, writes a file or sends user text elsewhere. This keeps the focus on who
may approve each action and what happens when a tab goes away.

## Run and test

From this directory, with a current `galec` on `PATH` (no installs):

```sh
galec run test.gl                        # state machine and concurrent workers
galec run rpc_test.gl                    # real dispatch + SSE, no socket required
galec run client.gl > client.ts          # regenerate after contract changes
ALICE_TOKEN=demo-alice BOB_TOKEN=demo-bob galec run main.gl
```

The loopback server requires distinct nonempty tokens. Use only throwaway
credentials for this demo. `App.tsx` is a sample component, not a bundled UI.
Place it and the generated `client.ts` together in an existing React TypeScript
app, render `<App />` and proxy `/rpc` without buffering to
`http://127.0.0.1:8787` (preserve the path). The client uses fetch for both
JSON and POST event streams; no credentials are built into the client.

**Try it:** sign in as `demo-alice`, start two reports, then trust the remaining
pages of the first. Allow one page of the second. Disconnect the feed for five
seconds. Reconnect: the first should be done and the second waiting on page 2.
Deny or cancel it. Open another tab as `demo-bob`; its queue starts empty and
its first job still needs approval. Signing out closes the feed, not the jobs.

### Without React

Run this in a second shell against a fresh server. Leave the watch open or stop
it with Ctrl-C; run commands in another shell with the same helper.

```sh
ALICE_TOKEN=demo-alice
rpc() {
  curl -NsS -H "Authorization: Bearer $ALICE_TOKEN" -H 'Content-Type: application/json' \
    -d "$2" "http://127.0.0.1:8787/rpc/jobs.$1"
}
rpc start '{"title":"Summary"}'
rpc start '{"title":"Details"}'
rpc watch '{}'
# After both jobs reach waiting (revision 2 on each job):
rpc decide '{"id":1,"revision":2,"choice":"trust"}'
rpc decide '{"id":2,"revision":2,"choice":"once"}'
rpc watch '{}'
# Stop only job 2:
rpc stop '{"id":2}'
```

## Named sessions and page permissions

A session groups one owner’s reports. It is not an authentication session or a
shared trust boundary. `jobs.start` still creates a standalone job (`sessionId`
0). To try groups, use the same `rpc` helper on a **fresh** server:

```sh
rpc open '{"name":"Weekly"}'            # returns session 1
rpc run '{"sessionId":1,"title":"Summary"}'
rpc run '{"sessionId":1,"title":"Details"}'
rpc watch '{}'                          # wait for two pending permissions
# In another shell with the helper:
rpc decide '{"id":1,"revision":2,"choice":"trust"}'
rpc decide '{"id":2,"revision":2,"choice":"once"}'
# Wait five seconds. Summary is done; Details is waiting on page 2.
rpc close '{"sessionId":1}'
```

`jobs.watch` includes `sessions` and `jobs` in each snapshot. Group jobs by
`sessionId`, not by name. Within each job, `agents[0]` is the report coordinator
(parent `-1`). Its three children (`parentId: 0`) simulate page agents, one
active at a time. These are logical roles in one state machine, not separate
processes. Agent IDs are local to the report.

When approval is required, `job.pending` identifies the action (`publish`),
agent ID (page number), and job revision. Send **that job’s ID** and the
pending revision to `jobs.decide`. `once` approves only that page; `trust`
approves that report’s remaining pages, never its siblings; `deny` ends the
report. At all other times `pending` is null. Clients cannot supply an action,
agent, trust flag or owner when launching a report.

`jobs.close` marks the session closed and cancels all its active reports in
one locked transition. Pending decisions and in-flight worker revisions become
stale. Already published pages, terminal jobs, standalone reports and other
sessions are unaffected. Closed sessions remain visible; trying to run in or
close one again returns 409. `jobs.stop` still targets just one report.

## Why the jobs are independent

- `models.gl` defines the wire records. `api.gl` uses `typed<I, O>()` from
  `std/rpc` directly; no generated Gale bindings are needed. It authenticates every call
  before routing it to the principal's own `Mutex<Board>`. IDs are owner-local;
  identical IDs on different boards refer to different jobs. A start request
  accepts only a title. The server sets `trusted: false` on every new job.
- `jobs.gl` serializes only short state transitions. A task sleeps outside the
  lock and checks the job revision before committing a step. Waiting for
  approval ends that task. An accepted `once` or `trust` decision launches a
  continuation; `deny` is terminal. Trust applies only to the fixed publish
  action for that particular report. Duplicate, stale or invalid decisions
  fail with 409. Cancellation invalidates outstanding work, not prior effects.
- The **job revision** authorizes a specific pending decision. The **board
  revision** is the SSE event ID, not a decision token. `jobs.watch` polls every
  200 ms and sends a full snapshot on changes, so intermediate states can be
  coalesced. A reconnect with `Last-Event-ID` equal to the latest revision
  waits for a change; otherwise it gets the current snapshot. A fresh tab or
  manual reconnect requests a snapshot without a cursor. Feed cancellation
  and failed writes stop only the watcher. The React client retries streams,
  not mutations, and doesn't overwrite newer snapshots with command replies.

This is an in-memory single-process demo. History is capped at 32 jobs and
32 named sessions per owner; restart to clear it. IDs and revisions reset on restart: discard old
clients/cursors and reload before starting new work. A deployed service would
need durable, non-reused identities, authenticated sessions over TLS, bounded
worker and subscriber capacity, and idempotent handling of external effects.

See [WEB_TEST.md](WEB_TEST.md) for frontend test instructions.

## Distribute one native executable

Build your React application with `App.tsx` and the generated `client.ts` as
above. For a dev proxy ensure that both `Host` and `Origin` match the local
backend or explicitly configure `serveWith` to allow the frontend's origin.
For production point `glc embed` at the compiled **public** directory containing
`index.html` and the bundles (not the source project, tokens or environment files):

```sh
glc embed /path/to/dist site.gl
galec build web.gl --release -o reports
ALICE_TOKEN=demo-alice BOB_TOKEN=demo-bob ./reports
```

Visit `http://127.0.0.1:8787/`. The executable serves both the UI and the
API. No proxy, filesystem asset directory or JS runtime on the server is
needed. `web.gl` also works with any other compiled frontend. Rebuild after
changing the assets. `tests/rpc.py` exercises this binary with a small test page.
