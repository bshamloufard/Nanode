# Spec: phase 7, finish

The plan's row: fixes from real use, a pass over the security list,
README, architecture notes, one-command setup, demo video. Done when a
newcomer can run Nanode from the README with their own keys.

This build is backend only and has no vendor keys yet, so two things are
said plainly wherever they matter: nothing has run against a real vendor,
and "fixes from real use" are the fixes from the reviews and from running
the whole system against the fakes. The first run with real keys is the
owner's, guided by `NEEDS_FROM_OWNER.md`; the setup script's job is to
make that run tell them exactly what is missing.

## Pieces

### 1. The security pass (one reviewer, read-only)

One section per line of the plan's security list (`docs/plan/build-plan.md`,
"Security": model keys, VM isolation, no inbound ports, git credentials,
user secrets, row-level security and signed links, untrusted content and
approvals, network policy, audit trail; "on the phone" is the iOS
track's). For each: where the code enforces it (file and function), the
test that would fail if it stopped holding, what is only true against
fakes, and what is not true. Then the known gaps gathered from every
phase's report and review (`docs/reports/`), each marked fixed, accepted
(with the sentence that says so in a contract or decision) or open.
Then anything new it finds, as findings with severity, as the phase
reviews do. Writes `docs/reports/phase-7/security-pass.md`.

### 2. Control plane (one implementer; `crates/nanode-control`, `crates/nanode-proto` where a route needs a type, `supabase/migrations` new files only, `.env.example`, `images/control/`, `scripts/build-control-image.sh`)

- `DELETE /v1/me`: deletes the caller's account data. Every thread goes
  the way a deleted thread goes (machines destroyed before objects,
  decision 0016), and the user's secrets, GitHub link, devices, settings
  and usage rows are deleted; the reaper carries it on if the request
  dies. Answers 202 at once; repeating is safe. When the service has the
  Supabase secret key it also deletes the sign-in user through Supabase's
  admin API; when it does not, the contract says the sign-in user stays
  and the client signs out. (An app with accounts must offer deletion in
  the app.) Contract first: the orchestrator writes the row in
  client-protocol.md and data-model.md.
- A per-user limit on the HTTP API as a whole (a token bucket in memory,
  per control plane; default 20 requests a second averaged over 10
  seconds, 429 `rate_limited` with `Retry-After`), and a per-address
  limit on the routes that take no token (the GitHub callback, the
  webhook is exempt: it has its signature and its size cap). This closes
  the gap carried since phase 1.
- `nanode-control --check-config`: reads the environment, prints one
  line per vendor (configured, missing with the variable names, or
  malformed with what is wrong, never a value), and exits non-zero when
  what is set cannot start a service. Without real keys it must still say
  exactly which variables each feature needs.
- `.env.example` matches the code: every variable `config.rs` reads is
  there with a comment, and none that nothing reads. A test compares the
  two so they cannot drift.
- The reaper's schedule: decision 0009 and data-model.md describe a
  Supabase Cron schedule that no migration creates. Find out what the
  code relies on (the control plane's own tick, or the cron endpoints)
  and make documents and code agree; if the cron is still wanted as the
  backstop for a control plane that is down, add it as a migration that
  does nothing where `pg_cron` is absent.
- `images/control/Dockerfile` (multi-stage, the release binary, a
  non-root user, a health check on `/healthz`) and
  `scripts/build-control-image.sh` with checks in the style of the
  sandbox image's. Railway builds from this Dockerfile (decision 0012).

### 3. Setup, README and demo (one implementer; `README.md`, `scripts/setup.sh`, `scripts/demo.sh`, `docs/`)

- `scripts/setup.sh`: the one command. With no keys it brings up the
  whole system on fakes (it is `dev-up.sh` with its prerequisites
  checked and installed where that is safe: the dev database, the
  harness's packages) and prints what to try. With a `.env` it checks it
  (`--check-config`), builds, and starts the control plane against the
  real services, printing for each missing piece the item of
  `NEEDS_FROM_OWNER.md` that supplies it. It never writes a secret into
  the repository: `.env` is ignored by git, and the script refuses to run
  if it is not.
- `README.md`: what Nanode is in five lines; try it in one command (the
  fake stack) with the five things worth trying (a prompt that opens a
  pull request, sleep and wake, a video, a terminal, a failing CI run);
  run it with your own keys (the accounts needed, each with what it costs
  and the variables it gives, taken from `NEEDS_FROM_OWNER.md`); deploy
  (the control plane's image, the sandbox image, the migrations, the
  GitHub App's settings); the layout of the repository; where the
  contracts, decisions and reports are; what is not built (the iOS app:
  `docs/ios-handoff.md`) and what has only run against fakes.
- The demo: `scripts/demo.sh` runs the product flow end to end on the
  fake stack with the command-line client standing in for the phone, and
  records it. The plan asks for a demo video; with no phone and no real
  model the honest form is a recording of that terminal session (made
  under a virtual display, as the agent's own proof videos are) plus the
  proof video the agent makes in it. If the recording is small enough it
  is committed under `docs/reports/phase-7/`; otherwise the script that
  makes it is, and the report says so.

### 4. Documents (the orchestrator, with one writer)

`docs/architecture.md` (drafted before phase 6 was joined; section 10
brought up to date), `docs/ios-handoff.md` (the linking flow now ends in
the app; what a terminal view must refuse and must say; account
deletion; the differences list emptied or renewed), the final report with
the token table for every phase, and `NEEDS_FROM_OWNER.md` as the one
list.

## The exit test

A fresh clone in an empty directory, following only `README.md`:
`scripts/setup.sh` brings the system up and the README's five things
work, by a script that reads the commands out of the README rather than
knowing them. That is the fake-stack half, and it is run. The real-keys
half cannot be run here: `--check-config` with an empty environment and
with a deliberately broken one must name every missing or malformed
variable, and the README's section must match what it prints.

## Must not

- Start a paid service, make anything public, or delete stored data
  outside test databases.
- Commit a secret or anything shaped like one.
- Change a contract without the orchestrator.
