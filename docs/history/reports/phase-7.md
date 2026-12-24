# Phase 7 report: finish

## Result

**The exit test passes as far as it can be run without keys, and against
fakes only.** The plan's exit test is: a newcomer can run Nanode from the
README with their own keys. No key for any real service exists yet (the
owner supplies them at the end), so the test was split in two. The first
half, running Nanode from the README with no keys, was done for real by
an agent that had only a fresh clone and the README. The second half
went as far as a person without keys can go: the README's instructions
for each account, the configuration check on an empty and a broken
`.env`, and a configuration the check calls complete. **Starting the
service against real Daytona, Anthropic, Supabase, GitHub or Apple has
not been done by anyone.** The first such run is the owner's, guided by
[NEEDS_FROM_OWNER.md](../../../NEEDS_FROM_OWNER.md).

| Exit check | Result | Evidence |
|---|---|---|
| A newcomer, with a fresh clone and only the README, brings the whole system up with one command and does each thing the README offers | Pass, fakes only: the stack came up and all five things to try, the extras and `scripts/demo.sh` worked as written on the first attempt | [phase-7/newcomer.md](phase-7/newcomer.md) |
| The same newcomer follows "Run it with your own keys" as far as stand-in values go: the check names every missing and malformed setting without printing a value, and leads to a configuration it calls complete | **Partly**, with stand-in values only: the check led to "would start" without the source being read and named each of three deliberately broken values without printing it, but it let a missing sandbox snapshot through and the README left out several things a real first run would hit. Those faults were then fixed (below); the fixes were not tried by a second newcomer | same file |
| `scripts/check-readme.sh` in a fresh clone: every command block of the README runs as written against the fake stack | Pass, fakes only, on the final commit; the clone was clean afterwards | run by the orchestrator |
| `cargo fmt --check`, `cargo clippy -D warnings`, the extension's type check, the scripts' tests, `cargo test --workspace` | Pass: 1,058 tests (besides the end-to-end ones) and 97 script checks, 0 failed, none skipped | the orchestrator's run on e8a8e6b; that no test skipped itself, a run on 6404330 with the output of passing tests shown |
| GitHub's own CI on the pull request: the same checks on GitHub's runner (Ubuntu 26.04, git 2.56, Chrome 158), as root, with the screen's programs installed | "Build and test" passes: 1,081 tests (the 1,058 and the 23 end-to-end ones) and the 97 script checks, 0 failed, and no test skipped itself (the job fails if one does). "Secret scan" fails, as on every pull request: the false alarm of item 5 of the owner's list | the check runs on 5c7f1cb. **GitHub's check did not pass on phases 3 to 6 until this phase, and until this phase it ran fewer tests than it seemed to**; see "What GitHub's CI really said" below |
| The 23 end-to-end tests, repeated | Pass, fakes only: 23 of 23 in each of 3 runs one at a time and 3 in parallel before the last fix round (a9b4dfa), and in 1 and 2 more after it (e8a8e6b) | every run's output kept |
| The sandbox image builds, and its checks pass | Pass: 46 checks | `scripts/build-sandbox-image.sh` |
| The control plane's image builds, and its checks pass | Pass: 11 checks | `scripts/build-control-image.sh` |
| The service started with real keys | **Not run.** No keys. | |

The demo: [transcript](phase-7/demo.txt) and a
[recording of it](phase-7/demo.mp4) (a terminal session on the fake
stack: sign-in, a thread that opens a pull request, sleep and wake, the
agent's own screen recording, a shared terminal, a failing CI run that
wakes the thread), recorded on the final commit with
`scripts/record-demo.sh`. The model in it is the scripted fake.

## What exists now

- **One command.** `scripts/setup.sh` checks what is installed, says how
  to install what is missing, builds, and starts the whole system on
  fakes. With a `.env` it checks the configuration and, with `--start`,
  runs the control plane against the real services. It reads `.env` as
  plain `NAME=value` lines and never prints a value.
- **`nanode-control --check-config`**: one line per feature, eleven of
  them (configured,
  missing with the variable names, or malformed and why), and whether
  the service would start. One list of every variable
  (`config/vars.rs`) drives the check; tests hold that list, the code
  that reads the environment and `.env.example` to each other.
- **README** (what Nanode is, the one command, five things to try, your
  own keys account by account with costs, security in brief, what is not
  built) and `scripts/check-readme.sh`, which runs the README's command
  blocks so it cannot drift.
- **[Architecture notes](../../architecture.md)**: thirteen sections, from
  the life of a thread to what is fake and what is real.
- **[iOS handoff](../../ios/client.md)** for the track this build skipped.
- **The control plane's image** (`images/control/Dockerfile`, 66 MB, a
  non-root user, bases pinned by digest) for Railway.
- **Who may use the service**: `NANODE_ALLOWED_USERS`, required.
- **Account deletion**: `DELETE /v1/me`, `nanode account delete`.
- **A request limit** per user and, without a token, per address.
- **`scripts/install-cron.sh`**: the two Supabase Cron jobs that keep
  clean-up going while the service sleeps.
- **A record of every push**: the `git.pushed` event, written by the
  control plane.

## The newcomer test

An agent was given a fresh clone, the README and nothing else, with
orders to follow it as written and fix nothing
([its report](phase-7/newcomer.md)). The path without keys worked
throughout. On the path with keys it found twelve faults, the most
serious being that the check called the sandbox ready when no snapshot
of Nanode's own image was configured: every thread on the first real
deployment would have failed. Now `DAYTONA_SNAPSHOTS` is required and
the check names it. The others were things the README left to
searching (where each vendor shows each value, what `--start` on a
laptop is for, how the cron script gets its settings) and small
inconsistencies; what was done about each is in
[fix-decisions.md](phase-7/fix-decisions.md). The corrected README was
checked mechanically (`scripts/check-readme.sh`) but **not read again
by a second newcomer**, and where each vendor's values are found was
written from knowledge of the vendors' dashboards, not checked against
them and not tried with an account.

## The security pass

One agent that wrote none of the code went through the plan's security
list line by line: where the code enforces each line, the test that
would fail if it stopped holding, what is only true against fakes, and
what is not true. It then gathered every known gap from the earlier
phases and looked for new ones. [The pass](phase-7/security-pass.md)
has 2 high, 4 medium and 7 low findings; a second agent then
[reviewed the code this phase added](phase-7/review.md) (0 high, 2
medium, 10 low). What was decided for each is in
[fix-decisions.md](phase-7/fix-decisions.md); the rules that came out of
it are decision
[0020](../../decisions/0020-who-may-use-it-and-what-is-enforced.md).

**Three things the owner should know, because documents said otherwise
before this phase:**

1. **Anyone who could sign up could use the operator's keys (H1).** A
   Supabase project lets anyone sign up unless it is told not to, and
   the control plane accepted any valid token. Fixed: the service does
   not start without a list of who may use it, and refuses everyone
   else before anything is stored. The owner still has to turn open
   sign-ups off in Supabase (owner's list, item 16).
2. **"Deploying or spending money needs approval" is not enforced, and
   could not be (M2, M3).** This is a line of the plan's security list.
   The control plane holds exactly one thing for approval: a push to a
   repository's default branch. Every other approval is the agent
   asking because it was told to. An agent with a deploy key among its
   secrets and a shell can deploy without asking, and a branch it pushes
   runs the repository's CI with that repository's secrets. Nothing was
   built to change this; it is now stated in decision 0020, the events
   contract, the README and the iOS handoff, and it is the owner's
   decision whether to build real enforcement (owner's list, items 20
   and 22).
3. **On Daytona the agent could probably become root (H2).** Daytona
   runs a toolbox inside every sandbox that executes commands as root
   for whoever reaches its port. No key is in the sandbox to steal, but
   a root agent could rewrite its own thread's event log. Fixed as far
   as it can be without a real sandbox: the daemon's firewall refuses
   the agent's user those ports, reads its rules again every 30 seconds,
   and stops the agent when they cannot be kept. The port list comes
   from Daytona's published source, and the review found two routes the
   rule cannot cover. Only a real account can settle it (below).

Also fixed in this phase, each by an agent that did not write the code
and each with a test that fails without the fix:

- The service checks at start that its Daytona snapshots are VMs (M1).
  The check existed and nothing called it.
- Deleting a user in Supabase's dashboard left their stored objects for
  ever, and the hourly sweep was described but never scheduled (M4).
  Both paths now end in the same account deletion, and the service runs
  the sweep itself.
- A push that GitHub accepted left no record the agent could not have
  written itself (L1). The control plane now writes `git.pushed`.
- Proxy and git tokens lived an hour; now 15 minutes (L2).
- The table that records applied migrations was open to anyone holding
  the project's public key on Supabase. Found by the new row-level
  security test, which takes each client role as Supabase's Data API
  does and proves, for every table, that a user reads only their own
  rows and writes nothing.
- Account deletion: it ran inside the shared clean-up timer, where a
  slow store stalled every user (A1); writes racing it could survive
  (A2); sockets stayed open when the caller hung up (A3); its record
  was dropped after a day while tokens can live a week (A4).
- The cron secret was sent to Postgres inside statement text, where
  logs can keep it (K1). `setup.sh` could print part of a secret from a
  malformed `.env` (S3). The dev stack's directory could be planted by
  another local user (S1). `check-readme.sh` could delete a developer's
  new files (S2).

The reviewer could not find whether the harness's telemetry package
sends anything from the sandbox. The orchestrator read the installed
package: it holds interface types and in-memory and no-op
implementations, and no network code.

## What GitHub's CI really said

**The reports of phases 3, 4, 5 and 6 named CI as evidence that the
tests passed. That was wrong, and the orchestrator wrote it without
looking.** The numbers in those reports came from the orchestrator's own
runs in its container. GitHub's "Build and test" check had failed on the
head of each of those four branches, and nobody read it, because the
other check ("Secret scan") is red on every pull request for a known
reason and the red mark was taken to be only that. Phases 0 and 1 did
pass on GitHub, as their reports say. Looking properly, at the end of
this phase, found three things.

**1. One test failed on GitHub, and the fault was in the product.**
`capsule::tests::a_file_whose_name_is_not_utf8_is_listed` failed on all
four branches. The capsule's capture ran `git add --update -- .`, and
git 2.56, which GitHub's runner has, refuses that in a repository with
no tracked file yet ("pathspec '.' did not match any file(s) known to
git"); git 2.43, in the orchestrator's container and in the sandbox
image, accepts it. With the newer git, a repository whose files were all
still untracked would not have been captured. The capture now passes no
pathspec, which means the same thing to both. The sandbox image has git
2.43 today (from Ubuntu 24.04), so this would have shown in a sandbox
only after an image update.

**2. CI stopped at the first failing test binary**, cargo's default, so
nothing after the daemon's unit tests had run on GitHub since phase 3.
It now runs every test (`--no-fail-fast`).

**3. On GitHub many tests passed without running.** A test that lacks
something it needs prints `SKIPPED` and passes. GitHub's runner is not
root and had none of the screen's programs, so the tests of the agent's
confinement (they switch to another user) and of the screen skipped
themselves there, and cargo counted them as passed. In the
orchestrator's container, which runs as root and has the programs, they
ran: a run of the whole suite with the output of passing tests shown
(6404330) has 1,081 passed and no `SKIPPED` line. CI now installs what
the sandbox image installs for the screen, runs the tests as root, shows
the output of passing tests, and **fails if any test skipped itself**.
The first run made that way showed what the rule is for: the runner's
`sudo` (Ubuntu 26.04) ignores the option that keeps the environment, the
database's address was
lost, and more than 300 tests skipped themselves while the run reported
1,081 passed. With that fixed, every test ran on GitHub for the first time,
and one failed: a screen test took its screenshot a fixed half second
after opening the browser, before a busier computer had painted the
page. It now waits for the page.

The first two changes are on this branch (cb44f73) and were carried back
to the phase 3 branch (cd40cd7) and merged forward through phases 4, 5
and 6, so that those pull requests' own checks stop failing. GitHub's
"Build and test" now passes on the head of all five:

| Branch | Commit | Tests on GitHub's runner |
|---|---|---|
| phase 3 | cd40cd7 | 546 passed, 0 failed |
| phase 4 | 9bc16da | 669 |
| phase 5 | 93c60bb | 804 |
| phase 6 | 80958e2 | 973 |
| phase 7 | 5c7f1cb | 1,081, and none skipped itself |

The counts for phases 5 and 6 are higher than in those reports because
tests were added to those branches after the reports were written. The
third change is on this branch only: **on the phase 3 to 6 branches,
GitHub still skips the tests that need root or the screen**, and the
counts above include them as passed. They ran in the orchestrator's
container when each phase was verified, but those runs did not show the
output of passing tests, so that no test skipped itself there is known
for certain only for this phase's code. The evidence cells of the four
earlier reports are corrected and say this.

What this does not change: these are the same tests against fakes. The
sandbox image's and the control plane's image builds, and the repeated
end-to-end runs, are not part of GitHub's CI; the orchestrator ran them.

## Decisions made in this phase

- [0020](../../decisions/0020-who-may-use-it-and-what-is-enforced.md): who
  may use the service, what the control plane enforces and what is the
  agent's word, the provider's services inside the machine, account
  deletion, the request limit.
- Contract changes: `client-protocol.md` (the allowlist, the request
  limit, deleting the account, codes `not_allowed`,
  `recent_sign_in_required`, `account_deleting`, close code 4403);
  `data-model.md` (`account_deletions`, deleting an account, the trigger
  on `auth.users`, the reaper's schedule); `events.md` (`git.pushed`;
  which approvals are enforced); `daemon-protocol.md` (15-minute tokens;
  the firewall read again); `sandbox-provider.md` (the provider's ports
  closed to the agent). Rule 12 of decision 0019 corrected.
- New settings: `NANODE_ALLOWED_USERS` (required), `SUPABASE_SECRET_KEY`,
  `NANODE_TRUSTED_PROXY_HOPS`, `NANODE_BIND_ADDR`; `NANODE_MAX_SANDBOXES`
  now defaults to 20; `CRON_SHARED_SECRET` must be 32 bytes or more;
  `DAYTONA_SNAPSHOTS` is required with the Daytona provider.
- Three migrations: `account_deletions`; the trigger on `auth.users`;
  the migrations table closed to clients.
- No new dependencies.

## Known gaps

None hides a test that fails today.

1. **Nothing has run against a real service.** Every earlier report's
   "What a real account must confirm" still stands, and this phase adds
   the list below.
2. **The README's first line of instructions does not work yet.**
   `git clone https://github.com/bshamloufard/Nanode` gives the default
   branch, which holds only the seed commit until the phase pull
   requests are merged (owner's list, items 5 and 23). Until then:
   `git clone --branch phase-7-finish`.
3. **Only a default-branch push is an enforced approval** (above).
4. **Open from the security pass**: CI actions and the sandbox image's
   bases are not pinned by digest, and CI has no dependency audit (L7);
   secrets are not scrubbed from workspace files saved in a capsule
   (L4); no warning when a repository with deploy secrets is linked
   (M2); the `daytona` user's `sudo` in the sandbox image was not
   narrowed.
5. **Open from the code review**: the request limit's address table can
   be filled from about 100,000 IPv6 networks, which starves callers
   without a valid token (R1); the value of `NANODE_TRUSTED_PROXY_HOPS`
   on Railway is unverified (R2; owner's list, item 21); a single write
   of a secret, a device or a setting in flight at the instant an
   account deletion completes can survive it when the service has no
   admin key (the rest of A2); without the admin key, a device that was
   offline keeps its refresh token and can start the empty account
   again (A5).
6. **A thread whose machine the provider will not destroy keeps the
   service awake** and is retried every 30 minutes (found while fixing
   A1; it is thread deletion, from phase 3).
7. **Account deletion shows no progress**, and the comment in the first
   account-deletion migration still says the record is kept 24 hours
   (it is 7 days; an applied migration is not edited).
8. Promises the review found without a test, still without one: binary
   terminal frames, the model and git proxies and the webhook not being
   counted by the request limit; the cron routes not being limited; a
   daemon running under the closed-ports rule on a fake (the fake
   Daytona blanks the setting; the image checks cover the rule itself).
9. The fixes of this phase were not reviewed a second time. Each has a
   test that fails without it, and the whole suite was rerun.
10. The command-line client is awkward in places a script notices: no
    command waits for a thread to finish, `nanode run` does not print
    the thread's id on a line of its own, artifacts are fetched by kind,
    and `nanode term --exec` is noisy.
11. **The demo video is a terminal recording on the fake stack**, with a
    scripted model. A video of a real agent on a real phone needs the
    keys and the app.
12. Two tests failed once under load in this phase and passed in every
    other run, the final ones included:
    `a_missed_start_is_picked_up_by_the_next_tick` (control plane) and
    the firewall tests before their fix.
13. Open from earlier phases: as listed in the phase 6 report.
14. **GitHub's CI and the sandbox image are different systems.** CI
    runs on Ubuntu 26.04 with git 2.56 and Google Chrome; the sandbox
    image is Ubuntu 24.04 with git 2.43 and Chrome for Testing. Two
    faults were found only because they differ. CI does not build the
    sandbox image or the control plane's image and runs the end-to-end
    tests once. The strict CI (as root, no test may skip itself) is on
    this branch only, so it reaches the default branch when pull
    request 8 merges.

## What a real account must confirm

In addition to the earlier lists. In order of what is at stake:

1. **Daytona, the agent's confinement (H2, F1).** In a sandbox made from
   the snapshot, with the daemon started through the adapter, run
   through the toolbox:
   - `sudo nft list table inet nanode`: expect the line
     `meta skuid 1001 tcp dport { 2280, 22220, 22222, 33333 } reject`.
   - `sudo -u agent curl -sS -m 3 http://127.0.0.1:2280/version`, the
     same against the machine's own address
     (`hostname -I | cut -d' ' -f1`) and against `http://[::1]:2280/version`:
     expect "Connection refused" each time. As the toolbox's own user
     the first must answer.
   - Before the rule is in place (a sandbox without the daemon), as
     `agent`: `curl -s -X POST http://127.0.0.1:2280/process/execute -H 'Content-Type: application/json' -d '{"command":"id"}'`.
     This shows whether H2 was real and which user the toolbox runs as.
   - `sudo ss -ltnp`: compare the vendor's listeners with the four
     ports. The hosted daemon may be newer than the source that was
     read.
   - As `agent`, the two routes the rule cannot cover: the sandbox's
     own preview address for port 2280
     (`https://2280-<sandbox id>.<proxy domain>/version`), and every
     listening port on the gateway address (`ip route | awk '/default/ {print $3}'`).
     If either answers, the agent's user must be refused those
     addresses too.
   - That `nft` works there at all (owner's list, item 11), and whether
     anything in the VM reloads the firewall.
2. **Supabase.** That the two new migrations apply (a trigger function
   on `auth.users`; revoking on `_sqlx_migrations`); that the access
   token carries `email` and `is_anonymous` as the allowlist assumes;
   that `DELETE /auth/v1/admin/users/{id}` with the secret key answers
   as the fake does; that `pg_cron`, `pg_net` and Vault accept what
   `scripts/install-cron.sh` sends.
3. **Railway.** That the image builds there from
   `images/control/Dockerfile`; the right value of
   `NANODE_TRUSTED_PROXY_HOPS` (owner's list, item 21); whether an idle
   service is put to sleep and woken by the cron jobs.
4. **`--check-config` against real values**: it has only seen stand-ins.

## Subagent tokens

| Agent | Tokens |
|---|---:|
| iOS handoff | 344,767 |
| Architecture notes | 95,499 |
| Documents brought up to date after phase 6 | 337,220 |
| Security pass | 120,943 |
| Setup, README and demo | 331,082 |
| Configuration check, image, cron script | 196,913 |
| Account deletion and the request limit | 217,512 |
| Daytona ports fix (H2) | 352,551 |
| Code review | 339,888 |
| Control-plane fixes | 155,003 |
| Script and firewall fixes | 365,974 |
| Account-deletion fixes | 356,503 |
| Fixes from the newcomer test | 356,408 |
| Newcomer test | 190,155 |
| **Total** | **3,760,418** |

Two agents (a control-plane fixer and a reviewer) were stopped by a
restart of the machine before they wrote anything and were started
again; what they had used is not known and is not in the table.

| Phase | Subagent tokens |
|---|---:|
| 0 Contracts and provider check | 2,899,600 |
| 1 Walking skeleton | 1,989,543 |
| 2 iOS core | skipped |
| 3 Sleep and the capsule | 1,975,358 |
| 4 Many threads | 2,208,300 |
| 5 The screen | 2,662,696 |
| 6 Terminal and connectors | 2,380,573 |
| 7 Finish | 3,760,418 |
| **All phases** | **17,876,488** |

The orchestrator's own tokens are not counted in any of these figures.
