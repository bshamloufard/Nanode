# Phase 0 code review

A reviewer that wrote none of the code read the Daytona adapter, the
daemon, the local provider, the contract types, the fake and the provider
check. Its verdict: the foundations are sound, and four findings had to be
fixed before phase 1 builds on them. All findings below were given to an
implementer that had written none of the code either; the state of each is
in the last column.

| # | Severity | Finding | State |
|---|---|---|---|
| H1 | High | On close code 4409 the daemon stopped connecting for good while still holding its lock, so nothing would ever restart it and the thread stayed dark. | FIX_H1 |
| H2 | High | The Daytona adapter uploaded the boot file in place and set its mode afterwards. A daemon reading the file in between saw truncated JSON, and the 404 that followed was reported as "machine gone", which would make the control plane destroy a healthy VM. | FIX_H2 |
| M1 | Medium | The daemon did not keep the control URL, so a restarted daemon with a session token and no boot file had nowhere to dial. | FIX_M1 |
| M2 | Medium | A permanent 400 from Daytona on start, pause or stop was retried until the deadline and then reported as retryable. | FIX_M2 |
| M3 | Medium | A huge `Retry-After` value panicked the adapter, and response bodies were read without a size limit, so a hostile sandbox could exhaust the control plane's memory. | FIX_M3 |
| M4 | Medium | `Debug` output of a daemon response printed user secrets and signed URLs. | FIX_M4 |
| M5 | Medium | The first daemon's own `hello` and `status` were not accepted by the contract types. | FIX_M5 |
| M6 | Medium | On Daytona the daemon ran as the agent's user, so the "root-only" token files protected nothing, and a boot file written at resume sat unread for its whole life. | FIX_M6 |
| L1 | Low | `ExposedPort` printed its URL and handle, both credentials, in `Debug`. | FIX_L1 |
| L2 | Low | The local provider's repeated `create` could return a machine that was not running. | FIX_L2 |
| L3 | Low | The local provider signalled a process group id read from a file without checking it was still its own. | FIX_L3 |
| L4 | Low | The daemon's token file was renamed into place without syncing its directory. | FIX_L4 |
| L5 | Low | The adapter's `list` had no overall deadline. | FIX_L5 |
| A | | The adapter trusted the toolbox URL Daytona returned and would have sent the account's API key to whatever host it named. | FIX_B |
| B | | The provider check printed PASS for steps of which it had checked only part. | FIX_C |

Clean, by the reviewer's reading: the shell quoting of `exec` arguments
(tested through a real shell), the `sudo -u` composition, token handling in
logs, URLs and error messages, the daemon's re-exec, and the types'
secret, blob-reference and frame code.

## Left open for the first real Daytona account

- Whether the toolbox parses `command` with a POSIX shell. The adapter's
  quoting assumes it does.
- Whether Daytona's toolbox proxy forwards the `Authorization` header, which
  carries the account's API key, into the VM. If it does, a sandbox could
  read the key, and the adapter must use a different credential for toolbox
  calls before any untrusted code runs.
- Whether a duplicate sandbox name is really refused with 409, on which
  `create`'s idempotency rests.
