# Phase 6: what was decided for each review finding

The orchestrator's decisions on the [security](review-security.md) and
[correctness](review-correctness.md) reviews. "Fix" means fixed in this
phase by an agent that did not write the code, with a test that fails
without the fix. Two fixers: **daemon** (terminals, the shared shell, the
extension, the daemon's secrets and workspace) and **control** (the
control plane and the fake GitHub). Where a fix changes what a client or
GitHub sees, the contract was changed first and the fixer builds to it.

## Security

| # | Decision | Who |
|---|---|---|
| S1 CI runs the thread did not start wake it | Fix. A run counts only when `workflow_run.head_repository.id` equals `repository.id` and its `event` is `push` or `pull_request` (webhooks.md, CI runs). A fork's pull request, a run started by hand and a scheduled run do nothing. The actor is not checked: someone who can start a run on the repository's own branch can already push to it. | control |
| S2 a passing run resets the loop limit | Fix. A passing run changes nothing; only a message from the user starts the count again. The fourth failure is one notice and later ones are silent. Decision 0019 rule 7 and webhooks.md say so. | control |
| S3 the linking page can be phished | Fix, by changing the flow. The browser page no longer links anything: it shows a link code, and the link is written when a signed-in client sends the code to `POST /v1/github/link`, and only for the user the link was made for. The page no longer shows a name the attacker chose. `NANODE_APP_LINK_URL` lets the page open the app with the code. Decision 0019 rule 2 records why the first design was dropped. | control |
| S4 user terminals are the agent's | **Stated, and hardened a little.** Every terminal runs as the agent's user by design (rule 10): the user's terminal shares the agent's tools and environment, which is its purpose. The client protocol now says the agent can see what is typed there and that a client must say so; the iOS handoff carries it; a second user for the user's terminals is recorded as an option for the owner (NEEDS_FROM_OWNER item 15). Hardening: the daemon turns on the kernel's rule that a process may only trace its own children where it can. | daemon, orchestrator |
| S5 a left-over process can forge the end of a command | Fix what can be: the terminal's value is no longer in any process's environment, and the mark that ends a command carries a value made for that command alone. A program that inherited the terminal can still print into a later command's output; harness-pi.md says the output is what appeared on the terminal, not proof of who printed it. | daemon |
| S6 the log quote can be closed early | Fix. The two marks carry 16 random hex digits made for the trigger; format characters and line separators are removed from the quote and from names. The fake's job logs get GitHub's timestamps at the start of each line so the test shows what GitHub sends. | control |
| S7 no per-user limit on GitHub-backed routes | Fix the cheap parts: `install-url` is limited to 6 a minute per user; thread creation checks the thread id before it asks GitHub; a refusal by GitHub is kept for 30 seconds like an allowance is kept for 5 minutes. A general rate limit on the HTTP API is a known gap (it has been since phase 1) and goes to phase 7's security pass. | control |
| S8 escape sequences reach the client | Stated in client-protocol.md and the iOS handoff: what a client's terminal emulator must not honour. The bytes are relayed unchanged by design. | orchestrator |
| S9 secrets can exceed what an environment holds | Fix. A user's secret values together hold at most 256 KiB. | control |
| S10 secret limits not written down | Contracts corrected: a tool's result goes to the model as the tool gave it (four places, not three); the agent's terminal keeps the values of the moment it was made. More names are reserved (the shell's prompt and start-up names, certificate bundles, git's command and configuration names). | orchestrator |
| S11 small missing bounds | Fix: a terminal's queued input is bounded (4 MiB; more is dropped and logged); the job log's redirect is followed over `https` only (plain `http` only when the API itself is configured so, which is the fake); GitHub's answers at linking are read with a size cap. `term.resize` without a rate limit: accepted, the owner alone can send them. | daemon, control |
| S12 webhook delivery ids are not signed | Accepted for version 1 and written into webhooks.md ("What a signature does not cover"). | orchestrator |

## Correctness

| # | Decision | Who |
|---|---|---|
| C1 the daemon stops asking for secrets | Fix, with a test of connect, change, answer and the request that must follow. | daemon |
| C2 an incomplete command hangs the shell | Fix. It fails at once with status 2, a here-document without its end included; harness-pi.md says so. | daemon |
| C3 an interrupt misses a pipeline whose first process exited | Fix. | daemon |
| C4 replacing `PROMPT_COMMAND` stops the marks | Fix both halves: the hooks are put back before each of the agent's commands, and a command that removes them itself still ends when the shell is next ready. | daemon |
| C5 a mark lost after an escape and an intermediate byte | Fix. | daemon |
| C6 an empty command reports the last status | Fix: status 0. | daemon |
| C7 success answered for a terminal that has ended | Fix: `terminal_not_found`. | daemon |
| C8 `term.open` can take 150 seconds | Fix: one limit of 90 seconds, and waiting on the hub's notice instead of asking the database ten times a second. | control |
| C9 the index copy left in `.git` | Fix: removed however the diff ends, and left-overs removed at start. | daemon |
| C10 watches differ by the case of a repository's name | Fix: stored as GitHub spells the linked repository. | control |
| C11 an unchanged PUT sends `secrets.changed` | Fix. | control |
| C12 a late `terminal.closed` can close a new agent attach | **Not fixed; the contract corrected.** `agent` is the one id that is used again. The case needs the agent's shell to exit, the link to drop before the event is acknowledged, and a client to attach to the new shell in between; the client then sees its attach end and opens it again. Known gap. | orchestrator |
| C13 two quick pushes can leave the older commit on a watch | Fix: a watch's commit only moves forward in the order the pushes were answered. | control |
| C14 deleting a link during a confirm | Fix: the same lock. | control |
| C15 both directions blocked under heavy terminal traffic | Not fixed: suspected, not shown. Recorded as a known risk; the connection's ping would end a stuck one and both sides reconnect. | — |
| C16 the quote is the end of the first 1 MiB | Fix: the log is read to its end, up to 20 MiB, keeping only its tail. | control |
| C17 differences from Pi's `bash` | Fix the description (a command that asks for input waits for the user) and the timeout (as Pi takes it). Background jobs left by a timed-out command keep running in the shared shell: stated in the tool's description, since the shell is kept. | daemon |
| C18 archived threads are woken by CI; the sweep has no index | Fix both. A redelivery older than seven days acting again: accepted (see S12). | control |
| C19 a dropped key version silently hides secrets | Fix the silence: the control plane logs at start how many stored secrets no key in the ring opens. Sealing again under a new key is a known gap, stated in `.env.example`. | control |

Also fixed, found while joining: the control plane waited 10 seconds for a
diff the daemon is allowed 60 for (control); a deleted secret stayed in
the environment of terminals opened later, and a secret could replace a
variable the machine set itself in a terminal (orchestrator, at the
join, with a test).
