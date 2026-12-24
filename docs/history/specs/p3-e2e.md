# Spec: the restore test and the idle test

Phase 3, second wave: starts when storage, the capsule service, the
lifecycle and the daemon's capsule code have been joined. One implementer.
`crates/nanode-e2e` (and the command-line client where it lacks something
the tests need). Read `p3-overview.md` ("The exit tests") and capsule.md
("The restore test").

## What

1. Extend the end-to-end harness: the fake S3 in the system it starts; the
   user's `idle_to_warm_secs` and `warm_to_cold_secs` settable to a second
   or two for a test (through the API, with the control plane's lower
   bounds relaxed by a test tunable, not by weakening the product's
   bounds); helpers to wait for a thread state, to list the provider's
   machines, to read a thread's workspace from the local provider's
   directory, and to compare two repositories' states.
2. `restore_into_a_fresh_machine` and `an_idle_account_runs_nothing`, as
   the overview defines them.
3. `a_lost_machine_is_restored`: kill the local machine's processes during
   an idle `active` thread and during an open turn; the thread is restored
   into a new generation and the next message is answered with the earlier
   conversation in the model's request.
4. `wake_from_warm_resumes_the_same_machine`: a message to a `warm` thread
   resumes rather than restores (the same machine directory, the same
   daemon `boot_id`).
5. `delete_removes_everything`: after `DELETE`, no machine, no object under
   the thread's prefix, no rows.
6. `nanode` gains `delete <thread>` and shows state changes in `watch`.
   `scripts/dev-up.sh` starts the fake S3 and gives the control plane its
   settings.
7. **Carried from phase 1** (`docs/reports/phase-1.md`, Known gaps 1, 2):
   `an_approved_push_goes_through_once`: the agent asks to push to `main`,
   the client approves, the same push succeeds, and a second identical
   push is refused. And one run of the walking skeleton with the daemon as
   root and a separate agent user (the local provider gains an optional
   agent user for this), asserting the agent's files and processes belong
   to that user. If the local provider cannot do it, say exactly why.

## How we will know it works

Each test passes three times in a row with `--test-threads=1` and with the
default thread count, leaves no process and no temporary directory, and
says `fake-only` in its output. The phase 1 tests still pass.

## Must not

- Loosen a test, add a sleep, or raise a timeout to get a pass. A failure
  is a component bug (fix it in its own commit if small and certain, and
  report it) or a contract problem (report it).
