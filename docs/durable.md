# Work that survives a restart

Use `std/task` to keep working after a function returns. Use `std/durable` to keep working after the **process** exits. The application drives the work. There is no daemon, background thread, or wakeup while the application is closed.

`std/durable` owns workflow registration, replay, effect policies and driving. It has no database dependency. `open(adapter)` takes a value implementing the public `Adapter` contract. SQLite is the first storage adapter. A project or package can provide another without changing the workflow or registering it with the compiler.

## Five-minute quickstart with SQLite

Install Gale 0.1.4 or later. Use a private, writable directory on a local disk. SQLite 3.24+ comes with macOS; Linux needs `libsqlite3.so.0` (Debian/Ubuntu: `libsqlite3-0`). Only programs that import `std/durable/adapters/sqlite` directly or transitively link SQLite.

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

**Not exactly once.** A local commit can't prove what a remote system did. An explicit error from an effect also stops as `unknown`; a workflow or step error stops as `failed`. There is no automatic retry of reported errors. For `unknown`, inspect `history()` and reconcile with the provider before starting replacement work under a new ID. Do not edit the journal or blindly resubmit. Crashes and panics aren't reported errors; the next drive attempts recovery.

## Replay and upgrades

- `start(id, input)` atomically inserts a run or returns the existing handle. The nonempty ID is unique within the adapter’s store. A different workflow, version or input for that ID is an error. `openRun(id)` needs no binding and never creates a run.
- Bind each `(name, positive version)` once per store. Only matching versions run. Keep old bindings for unfinished runs; start changed workflows under a new version and new IDs. The SQLite adapter rejects newer database formats. There is no automatic workflow migration.
- Every resumption runs the function from the top. Keep code outside operations deterministic. Record time, randomness and external reads in repeatable steps. Include **all** data affecting a callback in its input. Don't share `Run` with another task, nest operations, or retain it past the callback.
- The journal checks position, kind (including effect policy), name and exact input, including sleep duration. Mismatches and early returns before the recorded tail stop as `diverged`. This can't detect changed code inside callbacks, unrecorded I/O or a changed final calculation. Completed runs never replay.

## Driving, observing and stopping

- `driveUntilIdle()` processes eligible work serially and returns without waiting for future timers or signals. `serve(token)` polls with a 100 ms pause when idle. Pass a `std/task` cancellation token; cancelling it stops the driver between runs, not the runs themselves. Use another task for a responsive UI. A blocking callback holds up other workflows.
- `try run.sleep(name, ms)` persists an absolute wall-clock deadline (0–3,153,600,000,000 ms delay). Changing the system clock can advance or delay wakeup. `try run.waitFor(name)` returns the oldest matching `try handle.signal(name, payload)`, even if sent before the wait. Each call queues another signal. Consumption and recording are atomic.
- `status()` returns `ready` (including executing), `sleeping`, `waiting`, `completed`, `failed`, `cancelled`, `diverged` or `unknown`. `result()` returns only a completed result, otherwise throws with state and diagnostic. `history()` returns ordered operation records: `name`, `kind`, `input`, `confirmed`, `output`, `key`, `wakeMs` (Unix milliseconds). It is not an audit of individual attempts.
- `cancel()` persists a stop request; terminal states are unchanged. A callback already admitted may finish, and external effects cannot be undone. Check for pending effects before taking corrective action. A pending unprotected effect takes precedence over cancellation and becomes `unknown`.
- Storage and driver errors propagate to the application. Fix the cause, reopen the same store and drive again. Use only the handles returned by the API.

### SQLite storage

Keep the database, SQLite sidecars and `.driver` lock file together. SQLite releases the single-driver lock on process death. Other processes can start, signal, inspect or cancel while a callback runs. Don't hard-link, replace, or move an active database. Use a trusted private directory: payloads and keys are plaintext. History, runs and unmatched signals are retained; budget disk space and use SQLite-aware backups. This isn't a distributed queue or a transaction with your application's separate database.

## Implementing an adapter

Import `Adapter` and the journal types from [std/durable](../std/durable.gl). Return an `Adapter` record of closures from your own module. Capture connection settings or shared state in the closures; copies must refer to the same store. Consumers can then use `open(try myAdapter(config))`. No SQL dialect, path, database handle, or vendor identifier crosses the boundary. See the [SQLite implementation](../std/durable/adapters/sqlite.gl) and the [scripted recovery test](../tests/durable_adapter.gl). The test double is not persistent storage.

Gale closures return errors as values. `Failure` is `null` on success or `DurableError` on failure. `JournalResult<T>` returns `T` or `DurableError`. Only `next` and `resume` have a third outcome: `null` means idle or suspended, **not** a storage error. An empty string is a valid confirmed result.

Each operation below must be atomic with respect to other callers. A write must survive process death before the adapter reports success. Never hold a journal transaction across application code.

| Operation | Required behavior |
|---|---|
| `start` | Create a ready run or accept the same ID, workflow, version and input. Reject conflicting reuse. |
| `snapshot`, `history` | Read state and result (or diagnostic), and journal events in zero-based position order. `snapshot` rejects missing IDs. |
| `exclusive` | Acquire sole driver access for this store, invoke the supplied function synchronously once, release on success or error, and return its error unchanged. Do not call it if acquisition fails. Allow other clients to inspect, start, signal and cancel. Recover ownership after process death without permitting overlapping drivers. |
| `next` | Wake due timers. Return a ready run for exactly this workflow/version, or `null`. Include the existing journal length and whether any `unsafe` intent is unconfirmed. Selection must not lose a run on crash. |
| `begin` | Only for a ready run, return the original event at `(id, position)` or persist a new unconfirmed intent. Report `created` only for a fresh insert. Preserve kind (`step`, `keyed`, `unsafe`, `sleep`, `wait`), name and exact input. Generate a unique stable key for `keyed` and an absolute Unix millisecond deadline for `sleep` from the decimal delay input. Other keys and deadlines are `""` and `0`. Never overwrite an existing event: the engine checks for divergence. |
| `confirm` | Record the callback output at this position without overwriting an earlier confirmation. |
| `resume` | For a pending `sleep`, confirm with `""` when due. For a `wait`, consume the oldest matching signal and confirm its payload in the same commit. Return the confirmed string, or persist the pending sleep/wait and return `null`. Do not lose a concurrent wakeup. |
| `signal` | Enqueue a named payload for an active run and wake it if waiting for this name. Reject terminal runs. |
| `cancel`, `finish` | Cancel only active runs; finish only ready runs. Preserve terminal states. An unconfirmed `unsafe` effect takes priority and forces `unknown`. |

Before using a new adapter for real work, exercise the [recovery scenarios](../tests/durable.py) against its storage, including process death between intent and confirmation, concurrent drivers, FIFO signal delivery and rollback. The SQL trigger and schema checks in that harness are specific to SQLite.

## Verify recovery and measure cost

From the checkout root, after building the compiler:

```sh
python3 tests/durable.py target/debug/glc --backend native
python3 tests/durable.py target/debug/glc --backend native --bench 500
```

Use `--backend llvm` with an LLVM-enabled compiler. The [harness](../tests/durable.py) kills a real executable during a delay, during callbacks and after confirmation, then opens the same files from fresh processes. It also builds and runs the application-defined test adapter and checks that only the SQLite executable loads SQLite. The benchmark starts and drains the given number of one-step workflows in a fresh store, verifies completion, and reports wall time, CPU, peak child RSS, database and executable sizes. It includes process startup and local disk commits, not compilation or network I/O.
