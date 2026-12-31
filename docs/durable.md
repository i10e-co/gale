# Work that survives a restart

Use `std/task` to keep working after a function returns. Use `std/durable` to keep working after the **process** exits. The application drives the work. Workers exist only while driving. There is no daemon or wakeup while the application is closed.

`std/durable` owns workflow registration, replay, effect policies and driving. It has no database dependency. `open(adapter)` takes a value implementing the public `Adapter` contract. SQLite is the first storage adapter. A project or package can provide another without changing the workflow or registering it with the compiler.

## Five-minute quickstart with SQLite

The quickstart works with Gale 0.1.4. For the new controls below, install Gale 0.1.5 or later. Use a private, writable directory on a local disk. SQLite 3.24+ comes with macOS; Linux needs `libsqlite3.so.0` (Debian/Ubuntu: `libsqlite3-0`). Only programs that import `std/durable/adapters/sqlite` directly or transitively link SQLite.

From the root of the Gale source tree, using the installed compiler:

```sh
mkdir -p target/mailbox
glc build docs/examples/durable.gl -o target/mailbox/welcome
cd target/mailbox
./welcome                 # Looking up profile, sleeping
sleep 2
./welcome                 # completed, letter-<key>.txt
./welcome                 # completed, same filename
cat letter-*.txt          # Welcome, ADA!
```

The [complete application](examples/durable.gl) writes a letter to a file instead of contacting a mail service. A retry replaces the same file. Here is the workflow:

```gale
function onboard(run: Run, user: string): string throws DurableError {
  const profile = try run.step("profile", user, () => {
    print("Looking up profile")
    return user.toUpperCase()
  })
  try run.sleep("welcome-delay", 2000)
  const message = "Welcome, " + profile + "!"
  return try run.effect("send", message, withIdempotencyKey, (key) => deliver(message, key))
}
```

On every launch, register the same code, start or recover the same ID, and run what's eligible:

```gale
import { open, DurableError } from "std/durable"
import { print } from "std/io"
import { sqlite } from "std/durable/adapters/sqlite"

export function main(): void throws DurableError {
  let { durableWorkflow, driveUntilIdle } = open(try sqlite("work.db"))
  const onboardWorkflow = try durableWorkflow("onboard", 1, onboard)
  const handle = try onboardWorkflow.start("signup:ada", "Ada")
  try driveUntilIdle()
  print(try handle.status())
}
```

`durableWorkflow` registers the workflow on the same store that `driveUntilIdle` drives. Registration changes the store, hence `let`. Pass a named function returning `string throws DurableError` directly. Gale adapts it to the expected `Outcome` callback, returning either a success string or a `DurableError` with a `message`. Propagate errors from run methods immediately, including suspension. Don't convert them into successful results or continue executing. Inputs, outputs and signal payloads are strings; use `std/json.stringify` and `decode<T>` for records. Keep their encoding stable.

## What can run again?

The adapter commits the operation's intent before invoking the callback and records its result after it returns. No journal transaction stays open across user code. If the driver dies between those commits:

| Call | Recovery |
|---|---|
| `run.step(name, input, repeatable)` | Invoke again. Use for reads, computations and other work safe to repeat. |
| `run.effect(name, input, withIdempotencyKey, send)` | Invoke again with the **same** persisted key. Pass it to a provider that deduplicates and returns the original receipt for at least the full retry horizon. |
| `run.effect(name, input, stopIfUncertain, send)` | Do not invoke again. The callback gets an empty key. The next driver marks the run `unknown`, even if the crash happened before sending. |
| Any confirmed operation | Use the saved output, including an empty string. Don't invoke the callback. |

**Not exactly once.** A local commit can't prove what a remote system did. An explicit error from an effect also stops as `unknown`; a workflow or step error stops as `failed`. These original calls do not retry reported errors. A crash or panic is not a reported error. Use an explicit policy for retries and [reconcile](#resolving-an-uncertain-effect) an ambiguous effect under its original ID. Don't edit the journal or start a replacement run to bypass uncertainty.

## Driving independent runs

`try db.driveUntilIdle()` and `try db.serve(stop)` remain serial. Opt in with `try db.driveUntilIdleWith(4)` or `try db.serveWith(stop, 4)`. The limit is **1–64 concurrent workflow invocations**, not a count of stored runs. Out-of-range values throw before work starts. No workflow annotations are needed.

- One coordinator rotates across bindings and excludes active IDs. SQLite queues new and newly woken runs behind older ready work. Different IDs may overlap; operations within a run never overlap. Protect shared application resources and choose a limit your downstream services can handle. Two blocked callbacks can still fill a two-slot driver.
- A worker returns to the pool on completion, failure, cancellation or suspension (timer, signal, backoff). Suspended runs have rows, not threads. With spare capacity the driver also checks for arrivals while another run is blocked. `driveUntilIdle` waits for admitted callbacks, not future deadlines or signals. Work arriving after the last scan needs another drive.
- `serve` and `serveWith` poll after 100 ms idle. Cancelling the **driver** token stops new dispatch once observed, drains admitted invocations and joins workers. It does not cancel workflows. On a journal error the driver also drains before returning the error. A callback that never returns can delay either indefinitely. No automatic rollback of user I/O is possible.

### Cancelling one run

`try handle.cancel()` commits a stop, then notifies the active `run.cancellationToken()` for this store. Copies share the flag. Other stores and processes are observed through one batched check of active IDs, normally every 10 ms plus scheduling and journal latency, not a hard deadline. `try handle.cancellationRequested()` reads the persistent flag. Calling `std/task.cancel` on the run token alone does **not** persist cancellation.

Check `isCancelled(token)` in long loops or pass the token to `std/http.sendCancellable`, `streamCancellable` or `std/command.runCancellable`. The engine never forcibly interrupts user code. Admission is the **intent commit**, not the first instruction of the callback. If cancellation commits first, no new operation is admitted. Otherwise the callback may still start or finish. A late success is recorded but cannot resume the run. A stop with an unresolved effect can show `unknown` **and** a stop request; reconciliation cannot restart it. Repeated cancellation is safe and does not alter already completed runs. Sleeping, waiting and scheduled retry work cannot wake a stopped run.

## Retrying one operation

```gale
let policy = retry(4)
policy.initialDelayMs = 500
policy.maxDelayMs = 5000
policy.maxElapsedMs = 30000
const receipt = try run.effectWithRetry("send", body, withIdempotencyKey, policy, (key) => send(body, key))
```

`stepWithRetry(name, input, policy, () => ...)` and `effectWithRetry(name, input, safety, policy, (key) => ...)` expect callbacks returning `Attempt`. Return a string on success, or a classification from `std/durable`:

| Result | Repeatable step or keyed effect |
|---|---|
| `transient(message)` | Retry a temporary rejection. |
| `retryAfter(ms, message)` | As above, never earlier than the provider minimum. |
| `uncertain(message)` | The request may have succeeded. Retry only because repeating is safe. An unresolved keyed effect ends `unknown` on exhaustion. |
| `permanent(message)` | Known failure; stop as `failed`. |
| Plain `DurableError` | Unclassified: fail a step, stop an effect as `unknown`. |

**`stopIfUncertain` never automatically repeats**, including after a classified error. A key only protects delivery if the receiver actually deduplicates it and can reproduce its receipt. Keep `maxElapsedMs` within its retention window, allowing for clock skew and in-flight requests. Without a policy, keyed crash recovery is unbounded. Never use a shorter-lived key for that case.

`retry(n)` counts the first admission in `n` (1–1,000,000). Defaults: 1 s initial delay, multiplier 2, 60 s cap, full jitter, 10 min elapsed. After attempt `k`, compute `min(maxDelayMs, initialDelayMs × multiplier^(k−1))`; with jitter choose 1 ms through that delay, then honor a larger provider minimum, even above the cap. For a fixed delay use `multiplier = 1.0` and `jitter = false`. Delays and elapsed limit must be positive and at most 3,153,600,000,000 ms, initial ≤ cap, multiplier 1–1,000. Invalid policies throw before admission. Invalid provider minima do not authorize a retry.

The first admission fixes the start time and policy. Every attempt is charged **before** the callback, including an interrupted one. A reported retryable failure and its chosen absolute deadline commit together. Restarts do not redraw jitter or replenish the budget. A crash before reporting may retry immediately if safe and within budget. Elapsed time limits new admissions, not a callback already running. A delay reaching or exceeding the remaining window exhausts the budget instead of shortening the wait. Inspect `handle.snapshot().result` for `RetryExhausted` and `handle.operations()` for the last failure. Storage errors propagate to the driver, not to the retry classifier.

## Resolving an uncertain effect

After a crash, drive once to classify pending unprotected effects. Pause the driver and inspect `const op = try handle.uncertainEffect()`. It returns the stable operation `id`, `revision`, `name`, original `input`, effect `policy`, `startedAt` (Unix ms), attempt metadata and diagnostic. Verify the **exact request** with the external system. Preserve the inspected ID and revision through the review; do not refresh them when applying an old decision.

| Decision passed to `try handle.resolve(op.id, op.revision, decision)` | What the next drive may do |
|---|---|
| `completed(receipt, evidence)` | Replay the supplied output at the original position and continue without resending. |
| `notExecuted(evidence)` | Permit a new admission there within the original budget. Use only with positive proof the prior request did not execute and cannot execute later. A missing response is not proof. |
| `abandoned(reason)` | Stop as `abandoned` without asserting success. A nonempty reason is required. |

Resolution runs no workflow code. SQLite requires exclusive driver ownership and atomically checks run, unknown state, operation and revision, writes the decision and updates the journal. Conflicting, duplicate and stale decisions fail. A new uncertain attempt has a new revision. If the operator loses the commit response, reread `resolutions()` before doing anything else. It records operation ID, revision, decision kind, timestamp and evidence in order; `history()` retains the original intent and any confirmed receipt. Stopped runs become `cancelled` regardless of decision. Verification and access control are application responsibilities.

### Runnable examples

- [Offline control example](examples/durable_control.gl): compile with `glc build docs/examples/durable_control.gl -o control` and run in a private directory. It simulates a lost acknowledgement, records a fixture receipt and cancels an independent run.
- [HTTP publication worker](examples/durable_publish.gl): build as `publish`. `./publish batch URL1 URL2` fetches drafts concurrently with retry and posts each to its URL plus `/publish` (201 with receipt). Use immutable, trusted draft URLs as IDs. `./publish drive` processes due work. `./publish cancel URL1` also works from a second process. `./publish inspect URL1` shows an uncertain operation and revision without dumping the draft. After provider verification, use `./publish resolve URL1 OP REV published TICKET RECEIPT`, `... absent TICKET` or `... abandon REASON`, then drive separately. Supply only the decision justified by the evidence. Avoid real secrets in shell arguments.

## Replay and upgrades

- `start(id, input)` atomically inserts a run or returns the existing handle. The nonempty ID is unique within the adapter’s store. A different workflow, version or input for that ID is an error. `openRun(id)` needs no binding and never creates a run.
- Bind each `(name, positive version)` once per store. Only matching versions run. Keep old bindings for unfinished runs; start changed workflows under a new version and new IDs. The SQLite adapter rejects newer database formats. There is no automatic workflow migration.
- Every resumption runs the function from the top. Keep code outside operations deterministic. Record time, randomness and external reads in repeatable steps. Include **all** data affecting a callback in its input. Don't share `Run` with another task, nest operations, or retain it past the callback.
- The journal checks position, kind (including effect policy), name and exact input, including sleep duration, and the complete retry policy. Mismatches and early returns before the recorded tail stop as `diverged`. This can't detect changed code inside callbacks, unrecorded I/O or a changed final calculation. Completed runs never replay.

## Timers, signals and inspection

- `try run.sleep(name, ms)` persists an absolute wall-clock deadline (0–3,153,600,000,000 ms delay). Changing the system clock can advance or delay wakeup. `try run.waitFor(name)` returns the oldest matching `try handle.signal(name, payload)`, even if sent before the wait. Each call queues another signal. Consumption and recording are atomic.
- `status()` returns `ready` (including executing), `sleeping`, `waiting`, `retrying`, `completed`, `failed`, `cancelled`, `diverged`, `unknown` or `abandoned`. `result()` returns only a completed result, otherwise throws the state. Use `snapshot()` for explicit access to state and result or diagnostic.
- `history()` returns ordered events: `name`, `kind`, `input`, `confirmed`, `output`, `key`, `wakeMs`. `operations()` adds stable identity, revision, attempts, limits, first start, next retry and last failure classification/message, not a log of every attempt. Times are Unix ms; zero denotes unset. Inputs, outputs, keys, evidence and application diagnostics may be sensitive. Don't log these records by default.
- Storage and driver errors propagate to the application. Fix the cause, reopen the same store and drive again. Use only the handles returned by the API.

### SQLite storage and migration

**Stop all old clients and back up the database before upgrading.** Opening a format-1 (v0.1.4) file automatically migrates it to format 2 in a transaction. A failed migration rolls back; fix the problem and reopen. Do not mix binaries. Old binaries refuse format 2, newer unknown formats are rejected, and downgrade requires a backup. Restoring a stale backup can lose confirmations; reconcile external effects first.

Existing IDs, events, keys, signals and timers are preserved. Legacy events have no retry policy, start time zero and a baseline attempt count of one (prior crash retries cannot be reconstructed). Legacy `cancelled` and `unknown` rows are marked stopped because format 1 could not distinguish cancellation in an unknown run. Evidence may still be recorded, but cannot resume those stopped runs. An unconfirmed unsafe intent in a legacy **ready** run is classified on recovery as usual.

Keep the database, SQLite sidecars and `.driver` lock file together. SQLite releases the single-driver lock on process death. Other processes can start, signal, inspect or cancel while a callback runs. Don't hard-link, replace, or move an active database. Use a trusted private directory: payloads and keys are plaintext. History, runs and unmatched signals are retained; budget disk space and use SQLite-aware backups. This isn't a distributed queue or a transaction with your application's separate database.

## Implementing an adapter

Import `Adapter` and the journal types from [std/durable](../std/durable.gl). Return an `Adapter` record of closures from your own module. Capture connection settings or shared state in the closures; copies must refer to the same store. Consumers can then use `open(try myAdapter(config))`. No SQL dialect, path, database handle, or vendor identifier crosses the boundary. See the [SQLite implementation](../std/durable/adapters/sqlite.gl) and the [scripted recovery test](../tests/durable_adapter.gl). The test double is not persistent storage.

Gale closures return errors as values. `Failure` is `null` on success or `DurableError` on failure. `JournalResult<T>` returns `T` or `DurableError`. `next`, `begin` and `resume` also allow `null`, meaning idle, admission durably denied or suspended respectively, **not** a storage error. An empty string is a valid confirmed result.

**Adapter upgrade from 0.1.4:** workflow calls remain source-compatible, but custom adapters must change `next`, `begin`, `Intent` and `confirm`, add `stopped`, `reject`, `operations`, `unresolved`, `audit` and `resolve`, and implement the transitions below. Don't stub safety checks. The driver may call different methods concurrently, including from independent worker threads. Share synchronized state; serialize short transactions if necessary. Never hold a connection mutex while running the exclusive callback. If ownership can expire, fence all admissions and writes against the current owner; expiring a lease alone does not stop a live callback.

Each operation below must be atomic with respect to other callers. A write must survive process death before the adapter reports success. Never hold a journal transaction across application code.

| Operation | Required behavior |
|---|---|
| `start` | Create a ready run or accept the same ID, workflow, version and input. Reject conflicting reuse. |
| `snapshot`, `history` | Read state and result (or diagnostic), and journal events in zero-based position order. `snapshot` rejects missing IDs. |
| `exclusive` | Acquire sole driver access for this store, invoke the supplied function synchronously once, release on success or error, and return its error unchanged. Do not call it if acquisition fails. Allow other clients to inspect, start, signal and cancel. Recover ownership after process death without permitting overlapping drivers. |
| `next(workflow, version, exclude)` | Wake due timers/retries. Fairly select a ready, unstopped ID not in `exclude` with its input, journal length and `uncertain` flag for any pending unprotected intent lacking verified authorization. Selection must not lose work on crash. |
| `begin(id, position, admission)` | Check readiness, stop, event identity (`kind`, name, input, retry policy), deadline and budget atomically. Create or retrieve the intent. Preserve stable operation ID, key for `keyed` and absolute deadline for `sleep`. Replay confirmed output unchanged. Increment `attempt` before allowing work. `created` means fresh or consuming explicit `notExecuted` permission. Never authorize an earlier unprotected intent otherwise. Return `null` only after durable refusal (e.g. cancellation, divergence or exhaustion). |
| `confirm(id, position, attempt, output)` | Check the current attempt, record output once, even after stop. Preserve cancellation. |
| `reject(id, position, attempt, rejection)` | Check the attempt. Record classification and diagnostic. Honor `terminal`, or schedule `delayMs` atomically with `retrying` and the absolute wake time. Enforce elapsed budget and preserve uncertainty and cancellation. |
| `stopped(ids)` | Return the subset with persistent stop requests in one batch. |
| `operations`, `unresolved`, `audit`, `resolve` | Provide ordered inspection and the exclusive revision-checked transaction described above. Never invoke user code or clear a stop. |
| `resume` | For a pending `sleep`, confirm with `""` when due. For a `wait`, consume the oldest matching signal and confirm its payload in the same commit. Return the confirmed string, or persist the pending sleep/wait and return `null`. Do not lose a concurrent wakeup. |
| `signal` | Enqueue a named payload for an active run and wake it if waiting for this name. Reject terminal runs. |
| `cancel`, `finish` | Persist stop independently on active or unknown runs, clear pending retries, finish only ready runs. Preserve terminal states and unresolved effects. |

Before using a new adapter for real work, exercise the [recovery scenarios](../tests/durable.py) against its storage, including process death between intent and confirmation, concurrent drivers, FIFO signal delivery and rollback. The SQL trigger and schema checks in that harness are specific to SQLite.

## Verify recovery and measure cost

From the checkout root, after building the compiler:

```sh
python3 tests/durable.py target/debug/glc --backend native
python3 tests/durable.py target/debug/glc --backend native --bench 500
```

Use `--backend llvm` with an LLVM-enabled compiler. The [harness](../tests/durable.py) kills a real executable during a delay, during callbacks and after confirmation, then opens the same files from fresh processes. It also builds and runs the application-defined test adapter and checks that only the SQLite executable loads SQLite. The benchmark starts and drains the given number of one-step workflows in a fresh store, verifies completion, and reports wall time, CPU, peak child RSS, database and executable sizes. It includes process startup and local disk commits, not compilation or network I/O.

### Local driver measurements

Run `python3 bench/durable/run.py target/debug/glc llvm` (or `native`). The [driver](../bench/durable/driver.gl) measures wall time inside the drive call, including worker startup and join, after seeding a fresh SQLite file in a separate process. One sample per cell on an Apple M4 Pro, macOS 26.2, release LLVM, local disk, default SQLite settings:

| Limit | 128 × 40 ms simulated I/O | 128 CPU jobs | Park 1,000 day timers | Drive already parked | CPU admission p50 / p95 | I/O admission p50 / p95 |
|---:|---:|---:|---:|---:|---:|---:|
| 1 | 6.090 s | 1.270 s | 0.540 s | 13 ms | 0.236 / 0.283 ms | 0.840 / 1.682 ms |
| 4 | 1.506 s | 0.370 s | 0.548 s | 10 ms | 0.271 / 0.671 ms | 0.603 / 1.404 ms |
| 16 | 0.402 s | 0.160 s | 0.566 s | 13 ms | 1.779 / 5.421 ms | 0.625 / 1.890 ms |
| 64 | 0.146 s | 0.156 s | 0.590 s | 13 ms | 2.510 / 13.653 ms | 0.508 / 1.112 ms |

CPU jobs perform three million modular arithmetic iterations each. Admission measures `Adapter.begin` end to end, including waiting for SQLite's shared connection and committing the intent. No driver reported a busy error. More workers helped overlapping waits, but CPU speed flattened by 16 and contention increased. Parking timers is dominated by journal writes; more workers did not help. For the separate serial `tests/durable.gl` benchmark (500 starts plus one-step completions), nine alternating fresh-file samples gave median 0.675 s on v0.1.4 versus 0.731 s here. Disk and host load varied considerably (ranges 0.560–1.219 s and 0.498–1.993 s). These are observations, not throughput guarantees.

| Limit | Empty peak RSS | I/O peak RSS | Parking peak RSS | 1,000 already parked peak RSS |
|---:|---:|---:|---:|---:|
| 1 | 2,432 KiB | 3,072 KiB | 3,440 KiB | 2,416 KiB |
| 4 | 2,480 KiB | 3,232 KiB | 3,616 KiB | 2,480 KiB |
| 16 | 2,720 KiB | 4,080 KiB | 4,416 KiB | 2,720 KiB |
| 64 | 3,552 KiB | 7,408 KiB | 7,648 KiB | 3,648 KiB |

Peak process RSS (`wait4`) includes SQLite caches, stacks actually touched and benchmark instrumentation. Scaling I/O from 1 to 64 cost about 69 KiB per additional configured worker. Reopening 1,000 parked runs at 64 cost about 0.096 KiB per run over empty; at smaller limits the difference was within measurement noise. These are approximate deltas, not heap object sizes or reserved stack space. The idle-drive time excludes opening the database. The [lifecycle suite](../tests/durable_lifecycle.py) separately verifies that a fast run completes behind 1,000 parked runs, that a 100-run barrier reaches exactly four active callbacks, and that termination before and after reconciliation commit leaves an intact journal.
