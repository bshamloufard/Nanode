# Phase 0 report: contracts and provider check

## Result

**The exit check passes against fakes only.** No real Daytona account has
seen this code. The provider check passes against the local provider, and
through the Daytona adapter against a fake Daytona written from Daytona's
documentation. The first run against a real account is item 1 in
[NEEDS_FROM_OWNER.md](../../../NEEDS_FROM_OWNER.md).

| Exit check | Result | Evidence |
|---|---|---|
| Provider check, local provider, real `nanoded` | 13 of 13 steps pass; two points are reported **not checked**, because the local provider ignores the user and cannot revoke a port URL | [transcript](phase-0/provider-check-local.txt); test `the_provider_check_passes_against_the_local_provider` |
| Provider check, Daytona adapter against the fake Daytona, real `nanoded` | 13 of 13 steps pass, port revocation included; in step 4, user switching and own-kernel isolation are reported **not checked**, because the fake runs sandboxes as processes on the checking computer | [transcript](phase-0/provider-check-daytona-fake.txt); test `the_provider_check_passes_through_the_daytona_adapter_fake_only` |
| Provider check against real Daytona | **Not run.** No account. | |
| `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --workspace` | Pass: 147 tests | CI on the pull request |

## What exists now

- **Contracts** (`docs/contracts/`): events, client protocol, daemon
  protocol, Pi harness mapping, sandbox provider, capsule, data model and
  lifecycle. Each was reviewed by an agent that did not write it; the
  outcomes are decisions 0013 and 0014.
- **`nanode-proto`**: the contracts as Rust types, with 323 hand-written
  JSON fixtures that every type round-trips. The fixtures are the test
  vectors for the iOS app.
- **`nanode-sandbox`**: the provider interface, a Daytona v0 adapter, and a
  local provider (a sandbox is a directory and a process group) for
  development and tests.
- **`nanoded`**, first cut: the connection half of the daemon (boot file,
  session token, reconnect, single instance).
- **`nanode-fakes`**: a fake Daytona that really runs processes, so pause,
  resume, stop and port exposure do something.
- **`nanode-provider-check`**: the thirteen-step check any provider must
  pass, as a library and a binary.
- **Research** (`docs/research/`): Pi, Daytona, and the platform services,
  each checked against current documentation.
- **Decisions** 0001 to 0014 (`docs/decisions/`), all provisional.

## Where the plan and reality differ

Found while researching; each is recorded in a decision.

| The plan said | What is true | Decision |
|---|---|---|
| Pi, with "Pi Durable" for durable sessions | The package is now `@earendil-works/pi-coding-agent` (1.7.0 pinned). Pi Durable is a separate experimental SDK and is not used; Pi's own session file plus Nanode's capsule give durability. | 0010 |
| Pi works with the default model | Pi's thinking parameters are rejected by `claude-opus-5-5` unless a compatibility flag is set, and the proxy normalises one case. Verified against a fake model only. | 0010 |
| Daytona VM sandboxes | True on Daytona's v0 API. A v2 API in alpha since 2026-12-01 is different and is not targeted. VM or container is a property of the snapshot. | 0011 |
| Screen recording is MPEG-4 | Daytona's recorder writes H.264. Nanode records with its own ffmpeg. | 0011 |
| The control plane on any domain | On Daytona tiers 1 and 2 a sandbox can only reach a fixed list of hosts. `*.railway.app` is on it; a custom domain is not. | NEEDS 2 |
| Railway sleeps when idle | Only after about ten minutes with no outbound traffic, so the database pool must go fully idle. HTTP requests are cut at 15 minutes; WebSockets are not. | 0012 |
| A GitHub token in the sandbox for git | No GitHub token enters the sandbox. Git goes through a proxy in the control plane, which is also what enforces "pushing to the default branch needs approval". | 0013 |

## What a real Daytona account must confirm

The fake encodes these guesses. One run of the check against a real account
tests most of them.

1. A duplicate sandbox name is answered 409.
2. The toolbox answers 502 while a sandbox is paused or stopped.
3. A destroyed sandbox reads as `destroyed` briefly, then 404.
4. `list` hides destroyed and errored sandboxes unless asked.
5. A running session command's `exitCode` is null.
6. Session commands run in separate shells.
7. Sessions are cleared on stop and kept on pause.
8. `process/execute` kills the command on timeout and answers 408.
9. `process/execute` runs through `sh -c`.
10. The toolbox user has passwordless sudo.
11. The toolbox's default user is the `user` given at create.
12. Setting a file's owner through `/files/permissions` works.
13. The default mode of an uploaded file.
14. `GET /snapshots/{name}` accepts a name.
15. Activating an active snapshot is 400 "already active".
16. The inactive-snapshot message is "Snapshot X is inactive".
17. A pause checks the sandbox class (422) before the state.
18. Auto-pause on a container is refused with 400.
19. An expired or revoked signed URL is 403.
20. A preview of a sandbox that is not running is 502.
21. Expiring an unknown preview token is 404.
22. The pause response shows `pausing`; a rolled-back pause ends `started`.
23. The quota error's wording.
24. The names of the `Retry-After-*` headers.
25. Snapshots carry `sandboxClass`.
26. The format of `createdAt`.
27. Names as long as `nanode-{uuid}-{generation}` are accepted.
28. Setters answer 200 (201 is tolerated).
29. A stop loses the daemon, so it must be started again after `start`.
30. Daytona's default timers when none are given.
31. Labels are matched by containment.
32. A list page holds up to 200 items.
33. The error body is `{statusCode, message, error}`.
34. A VM's entrypoint does not start `nanoded` by itself.

Three matter more than the rest, because a wrong guess is a security or
correctness hole and not a failed test: whether the toolbox runs `command`
through a POSIX shell (the adapter's argument quoting assumes so); whether
Daytona's toolbox proxy passes the account's API key through to the VM; and
whether a duplicate name is refused (item 1), on which idempotent create
rests.

Also unknown until then: real pause and resume latency, whether WebSockets
pass the signed preview URL (the live view needs them), and whether an
organisation setting caps a sandbox's lifetime.

## Independent review

A reviewer that wrote none of the code reviewed the adapter, the daemon,
the local provider, the types and the check, and judged it not yet safe to
build on: two high and six medium findings. All are fixed, each with a
test. The findings are in [phase-0/review.md](phase-0/review.md).

## Not done in this phase

- No run against real Daytona, real Anthropic, or any real service.
- The sandbox image does not exist yet (phase 1).
- The daemon does nothing but connect.
- A demo recording: there is nothing to watch yet beyond the two check
  transcripts linked above.

## Tokens used by subagents

| Work | Tokens |
|---|---|
| Research: platform services, Daytona, Pi | 572,009 |
| Five contract reviews | 609,788 |
| Contract revision | 301,599 |
| Implementation: contract types, local provider and daemon and check, Daytona adapter and fake | 560,389 |
| Code review, contract alignment, fixes for the review | 855,815 |
| **Total** | 2,899,600 |

The orchestrator's own use is not in this table; the harness does not
report it per phase.
