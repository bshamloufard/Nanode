# Can a newcomer run Nanode from its README? Final report

Clone: `scratchpad/nn/Nanode`, branch `phase-7-finish` at `a9b4dfa`. The tree was clean at the start and is clean at the end. My running log is in `report-log.md`.

## Verdict
- **Part 1 (no keys): the claim holds.** The fake stack, all five "things to try", the "More" items and `scripts/demo.sh` all worked as written on the first attempt. The one deviation was choosing port 18480 with `--port`, found through `--help`. Everything ran against fakes.
- **Part 2 (own keys): it holds only partly.** The config check led me to "the control plane would start" without reading the source, and named every bad value without printing it. But a real first run would hit gaps the README leaves open: the snapshot is not flagged, a locally started control plane cannot be reached by sandboxes, `install-cron.sh` does not read `.env`, and vendor dashboard steps are missing. **Nothing was tried against a real service.**

## Steps
| Step | Worked as written | Minutes |
|---|---|---|
| `scripts/setup.sh --port 18480` until the stack is up | with a workaround (the port flag is only in `--help`) | 2.6 (README says 10 to 30; a concurrent cargo test was running) |
| Second terminal: env, whoami, github repos | yes | <0.1 |
| 1. Pull request | yes | 0.03 |
| 2. Sleep and wake | yes | 1.1 |
| 3. Video and live-view | yes (Chromium found on PATH as `/usr/bin/google-chrome`) | 0.1 |
| 4. Shared terminal | yes | 0.03 |
| 5. CI failure wakes the thread | yes | 1.1 |
| More: `--help`, `usage`, `secrets set` (redaction checked) | yes | <1 |
| More: `account delete` | yes | <0.1 |
| More: `scripts/demo.sh` | yes, exit 0, cleaned up after itself | 1.4 |
| Stop with Ctrl-C (SIGINT to its process group) | yes, nothing left running | 0.03 |
| `git status` afterwards | with a workaround: `?? change.mp4` from demo 3 | – |
| `cp .env.example .env`, then the check on the untouched file | yes | 0.6 (includes a 30 s build) |
| Fill each feature with stand-ins, then the check | yes, reached "would start, github and push off" | ~3 |
| Break three values | yes: each named by variable (or line number), no value printed | ~1 |
| `--start`, `install-cron.sh` | not run (per the brief) | – |
| Remove `.env` | done | – |

No step failed, so I retried nothing.

## Faults, most serious first
1. **The check says `sandbox: ok (Daytona)` with only `DAYTONA_API_KEY` set, though NEEDS_FROM_OWNER item 3 says no real sandbox works without your own snapshot.** `.env.example` says `DAYTONA_SNAPSHOTS` defaults to Daytona's stock `daytona-vm-*` snapshots, which have no `nanoded`. The check should report `DAYTONA_SNAPSHOTS` as missing for Daytona, and the README table should say it is required.
2. **`--start` "starts the control plane here, against the real services", but the README never says that sandboxes must be able to reach `PUBLIC_BASE_URL`.** A laptop is not reachable from Daytona; the README itself says Tier 1/2 sandboxes reach only listed hosts such as `*.railway.app`. Say when local `--start` is useful (a boot and migration check) and when you must deploy. Also, the check accepted a plain Postgres `DATABASE_URL` without mentioning that `supabase/local/auth.sql` must be applied first.
3. **`install-cron.sh` does not read `.env`.** Its header says "Environment (as for the control plane, for example from .env)", but `.env` must not be sourced as shell. The README should give the command: `DATABASE_URL=… PUBLIC_BASE_URL=https://… CRON_SHARED_SECRET=… scripts/install-cron.sh`. The check also says `cron: ok` with an `http://` `PUBLIC_BASE_URL`, though the script needs `https`.
4. **The check never mentions `SUPABASE_SECRET_KEY`** (README table; NEEDS item 17). Add an optional "account deletion" line.
5. **"Try it" says nothing about choosing a port (`--port N` / `NANODE_DEV_PORT`) or pointing at a Chromium (`NANODE_LOCAL_CHROMIUM_BIN`).** The port is only in `--help`; the Chromium variable is only in the start-up message and `.env.example`. Add: "Port 8080 taken? `scripts/setup.sh --port 18480`. A Chromium not on PATH: `NANODE_LOCAL_CHROMIUM_BIN=/path/to/chrome scripts/setup.sh`."
6. **Demo 3's `-o change.mp4` writes into the clone, where it shows in `git status` as untracked.** Use `-o /tmp/change.mp4`, or git-ignore it.
7. **Vendor steps the newcomer must look up outside the repository:**
   - **Anthropic:** where to create a key.
   - **Daytona:** where the API key and organisation id are; which registry to push the sandbox image to, its cost, and how Daytona authenticates to it.
   - **Supabase:** whether the Free plan is enough (only Pro storage pricing is given); where the pooler URL, the S3 keys and region, and the publishable key are; that you must create the private bucket yourself; how to turn off sign-ups and anonymous sign-ins.
   - **GitHub App:** where the slug and client id are.
   - **README table:** the Supabase row lists `S3_*` without saying they are optional.
8. **Inconsistencies:**
   - `CRON_SHARED_SECRET`: `openssl rand -base64 48` (README table, and the check's list) against `-base64 32` (`.env.example`, and the check's cron line).
   - `NANODE_ALLOWED_USERS`: the check says "item none" though NEEDS item 16 is exactly this.
   - `PUBLIC_BASE_URL`: `.env.example` says no trailing slash, but the check accepts one silently.
9. **`scripts/demo.sh` has no `--help`; `scripts/demo.sh --help` ran the whole demo.** When my `timeout 20` killed it, its second stack (port 8200, own process group) kept running and left `/tmp/nanode-demo.*`. I stopped it with SIGINT and removed the directory. Run as the README writes it, `demo.sh` was fine. The README should say it starts and stops its own stack.
10. **After `nanode account delete`, the fake dev user cannot sign in again** ("Invalid login credentials"). The README should say: restart the stack to get it back.
11. **Minor:**
    - Every check run prints "Building the control plane (the first build takes several minutes)…".
    - A bad `.env` line is named by number with no reason, and the message says "Fix those lines" for one line.
    - "relative URL without a base" is parser jargon for a URL with no scheme.
    - `nanode-dev-ci-fail` prints only `{} 200`.
    - `nanode whoami` when signed out repeats its message.
    - `nanode term --exec`, when piped, prints raw escape sequences (OSC 6973 markers and bracketed paste).
    - The `agent_runs_as_root` warning when run as root is unexplained.
12. **NEEDS_FROM_OWNER.md is written to one particular owner** ("Your Supabase account has no Nanode project yet. I can create it…"; items 5 and 23 about merging pull requests), yet the check points newcomers to it.

## Learned from somewhere other than the README
- `--port` / `NANODE_DEV_PORT`: from `setup.sh --help` (I guessed the flag).
- `.env` quoting rules: from `setup.sh --help` / its header. The README pointed there, and that was enough.
- `NANODE_LOCAL_CHROMIUM_BIN`: from the start-up message and `.env.example`.
- `demo.sh` starts its own stack: from its header.
- `install-cron.sh` takes its variables from the environment, not `.env`: from its header (README pointer, not enough), then a grep of the script.
- `.env.example` and NEEDS_FROM_OWNER.md (README pointers): enough for what each value is and which item supplies it; not enough for where to find it in each vendor's dashboard.

## Not tried
- `--start`, `install-cron.sh`, the image builds, Railway, or any real vendor or key.
- Bringing `github` and `push` to `ok`: that needs genuine RSA and P-256 keys, which I did not generate. Dummy PEMs were correctly reported as invalid, by variable name.
- Port 8080; interactive `nanode term`.
- Viewing live-view in a browser: I only fetched it and got HTTP 200.
- `nanode github link`; `scripts/check-readme.sh`.
- A machine without Chromium on PATH.
