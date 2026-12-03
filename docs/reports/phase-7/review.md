# Phase 7 review: the code

Independent review of `phase-6-terminal-and-connectors..phase-7-finish`
(tip c51d9b2), read only: no build, no tests run. Severity is for this
product as deployed by one operator for a handful of users. "Confirmed"
means confirmed by reading the code at the place named; "suspected" means
it depends on something the code alone does not settle.

Findings H1, M1, M4, L1, L2 and N2 of the security pass are being fixed
elsewhere and are not repeated here.

## 1. Account deletion and the request limit

### A1. Step 9 of the tick runs inline, serially, with network calls and no bound (medium)

Confirmed by reading `account.rs:127-184`, `account.rs:231-238`,
`lifecycle.rs:1525` and `lifecycle.rs:1746-1775`.

- The reaper runs one tick at a time (`ticking` flag). Step 9 calls
  `account::tick`, which runs `carry` for each account in turn and awaits
  it. `carry` calls object storage (two LISTs, each up to the S3 client's
  60 s `REQUEST_TIMEOUT`, `objects/s3.rs:26`) and Supabase Auth's admin
  API (10 s timeout).
- With storage or Auth slow or unreachable, every tick takes up to
  about 60-130 s per account being deleted. Turn limits, lost daemons,
  idle pauses and the slot queue (steps 2, 3, 4, 8) of every other user
  wait that long.
- With Auth refusing for good (a revoked or wrong admin key: any
  non-2xx, non-404), the deletion stays at `SignInLeft` and is retried
  every 10 s forever: two LISTs, one transaction and one Auth call per
  tick, with no backoff. `due_threads` counts the row
  (`store/lifecycle.rs:1481`), so the reaper never goes idle and the host
  can never put the service to sleep. Nothing tells the operator but a
  `warn` line every tick. The same holds for a machine that will not be
  destroyed (`ThreadsLeft`), which is cheaper per tick but also keeps the
  service awake.
- `delete_objects` (`account.rs:167-184`) loops "list the first page,
  delete it, list again" until a list comes back empty. `delete` treats
  404 as success (`objects/s3.rs:293-300`). If the store ever lists a key
  that its DELETE answers 404 for (an encoding difference between the
  list XML and the request path, or a lagging listing), the loop never
  ends and, because it runs inside the tick, the reaper stops for good.
  Suspected: it needs that storage behaviour.

Smallest fix: run step 9 with `carry_soon` (spawned, as the request and
the last thread's deletion already do) instead of awaiting it in the tick,
with at most one pass per user in flight; stop `delete_objects` after a
page that deleted nothing new (or after N pages) and return `ObjectsLeft`;
back off a failing account (e.g. retry at most once a minute, doubling)
and leave it out of `due` while it waits.

### A2. Writes to a user's own tables are not checked under the user's lock (low)

Confirmed by reading `api.rs:44-56` and `store/accounts.rs:175-194`;
the outcome is a race.

- The `User` extractor reads `account_deletions` once, outside any
  transaction, then the handler writes. Only `create_thread` re-checks
  under `lock_user` (`store/threads.rs:143-148`). `PUT /v1/secrets`,
  `PUT /v1/devices`, `PATCH /v1/me/settings`, `POST /v1/github/link` and
  `GET /v1/github/install-url` (which writes `github_link_attempts`) do
  not. The GitHub link is written under a different advisory lock
  (`lock_link`, `store/installations.rs:110`), which the deletion does
  not take, so a link being written while the request runs is not
  ordered against it at all.
- A request from the user's other device that passed the check just
  before the request's transaction committed writes its row after it.
  The tick's step 2 deletes such rows again, but for a user with no
  thread `carry_soon` reaches step 2 within milliseconds, so the late row
  can land after it.
- With the admin key, deleting the sign-in user cascades the row away.
  Without it, the row survives completion: the "empty account" a new
  sign-in finds holds, say, a secret or a device token.

Smallest fix: in those stores' write transactions take `lock_user` and
refuse when `account_deleting_in` is true, as `create_thread` does; or
repeat `FIRST_ROWS` and `user_settings` in `complete_account_deletion`'s
transaction under `lock_user`.

### A3. Closing the sockets depends on the request staying connected (low)

Confirmed by reading `account.rs:53-98`.

The first step's transaction runs in a spawned task, so it commits even
if the client goes away. Closing the user's sockets with 4403,
`forget_user` and `carry_soon` run afterwards in the handler's own future.
If the client hangs up while `start` waits for thread locks, or the 30 s
API timeout fires, hyper drops that future: the deletion goes on (the tick
picks it up), but the user's open sockets are not closed. They keep
receiving the thread list and events of threads being deleted, and a
socket's `auth` op (`client_ws.rs:353`) renews them without looking at
the deletion, for as long as the client has fresh tokens. The contract
says the sockets are closed "at once".

Smallest fix: do the closing, `forget_user` and `carry_soon` inside the
spawned task after the commit; and refuse the `auth` op when
`account_deletion(..).refuses(iat)`.

### A4. The 24-hour tombstone assumes tokens live less than a day (low)

Confirmed by reading `store/accounts.rs:219-228` against data-model.md
`account_deletions`.

Supabase lets a project's JWT expiry be set up to a week. Without the
admin key, a token issued before completion and used after the sweep
removed the row passes `refuses` and `ensure_user` makes the account again
(exactly what the tombstone is for). Nothing checks the assumption.

Smallest fix: keep the row for 7 days (Supabase's maximum), or have the
check-config / start read `exp - iat` of tokens seen and warn when it is
over 24 hours; and say in data-model.md which bound is assumed.

### A5. Notes on account deletion (no finding)

- **Lock order.** Every `lock_user` call is the first statement of its
  transaction (`store/threads.rs:144`, `store/accounts.rs:95,177`,
  `store/lifecycle.rs:717`); `start_account_deletion` then locks thread
  rows; nothing it touches has a key to `auth.users`. The in-memory thread
  locks are taken in id order and are held elsewhere only across one
  transaction (`core.rs:391-406`). I found no path that holds a thread's
  row and then needs the user's.
- **Tables.** Every table with a `user_id` is covered: `user_secrets`,
  `github_*` (four), `devices` at the request and again at step 2;
  `user_settings` and `usage_ledger` at step 2; `threads`, `events`,
  `client_messages`, `artifacts`, `approvals` with the threads (cascade on
  `thread_id`); `account_deletions` is the tombstone. Object keys have two
  prefixes, both swept (`objects.rs:124,135`). A late `usage_ledger`
  insert from an in-flight model call cannot land with the user's id once
  step 2 has run, because step 2 waits for every thread row to be gone
  and the insert's thread key then fails.
- **Another user.** Every query is by the user's id; the thread list is
  re-checked for ownership under the lock (`store/accounts.rs:112-118`);
  the object prefixes end in `/`. The one way another user is affected is
  A1 (the shared tick).
- **`iat` edges.** `recent` accepts a token whose `iat` is in the future
  (clock skew) and refuses one with no `iat`; `refuses` treats a missing
  `iat` as old. Both are the safe side. A token issued in the same second
  the deletion completed is refused (whole seconds against `now()`), which
  the e2e test allows for with its 1.1 s sleep.
- **Without the admin key**, other devices keep their refresh tokens. One
  that was offline during the deletion refreshes afterwards and, as the
  contract allows, starts an empty account without its user having signed
  in again. If that is not wanted, `DELETE /v1/me` can call Supabase's
  `POST /auth/v1/logout?scope=global` with the user's own token (no admin
  key needed) before answering.

### R1. One address can fill the address map and starve every new address (low)

Confirmed by reading `rate.rs:184-220` with `address_buckets_max`
100 000 (`core.rs:212`).

A bucket stays in the map until it is full again (10 s at 5/s, burst
50). An attacker who holds 100 000 /64s (two IPv6 /48s, routed to one
host) and sends one request from each every 10 s (10 000 requests a
second, all cheap 401s) keeps the map at its cap. Every other address
without a bucket then shares the one overflow bucket, which the attacker
drains as well: the GitHub callback page and every request with an
expired token are refused for every legitimate client. Requests with a
valid token are not affected. The full-map sweep also walks 100 000
entries under the mutex once a second.

Smallest fix: on overflow, evict the fullest bucket instead of sharing
one; or key IPv6 overflow by /48 so one network cannot hold more than
its share.

### R2. The address used behind Railway is unverified, and an overcount is spoofable (low, suspected)

Confirmed by reading `rate.rs:278-298` and `.env.example:35-39`.

`.env.example` recommends `NANODE_TRUSTED_PROXY_HOPS=2` on Railway and
says it is "not yet checked". If Railway's edge appends one entry, not
two, a client that sends `X-Forwarded-For: 198.51.100.7` makes the list
`[198.51.100.7, real]` and the service picks its forged entry: the
client chooses its bucket on every request (no limit), and can drain
the bucket of a victim's address. Set too low (or left at 0, the
default), every client shares the proxy's one bucket. The "fewer entries
than hops: take the leftmost" rule hides either mistake.

Smallest fix: check the value on a deployment before recommending it (an
owner's-list item), and let the default for Railway be a header the edge
overwrites rather than appends to, if Railway has one; log once at start
which address a request was given when the header has fewer entries
than `hops`.

### R3. Two things on the branch that the allowlist fix must route around (note)

- The request limit verifies the token and gives its user a 200-request
  bucket before anyone checks the allowlist (`rate.rs:342-347`). Users who
  are not allowed (and, with sign-ups open, made at will) each get one.
  Once `NANODE_ALLOWED_USERS` exists, an unlisted user's request should
  count against its address, and the `User` extractor should refuse it
  before its first query (today the first thing it does is read
  `account_deletions`, `api.rs:48`).
- `DELETE /v1/me` uses its own extractor, `Deleter` (`account.rs:34-42`),
  which skips everything the `User` extractor does. An allowlist added
  only to `User` leaves an unlisted user able to call it and get an
  `account_deletions` row written for them, which breaks "nothing is
  stored for them".
- Close code 4403 now means both "being deleted" and (per the contract)
  "not allowed"; the CLI says "the account is being deleted (4403)" for
  either (`nanode-cli/src/client.rs:142`, `term.rs:150`).

### R4. Notes on the request limit (no finding)

- Routes: the limit wraps `api`, `desktop`, `diff`, the GitHub pages and
  `/v1/ws` (`app.rs:305-313`); the daemon socket and both proxies are
  added after the layer, so a machine's own traffic is never limited. The
  fallback 404 is outside the layer, which is harmless.
- Before the limit, each request costs one token verification. A token
  with an unknown `kid` can wait on the key-set fetch (at most one a
  minute, 10 s timeout, `auth.rs:165-190`); concurrent ones queue on the
  fetch mutex but do no network work of their own.
- Memory: the user map is bounded by users seen within 10 s; the address
  map by its cap.

## 2. The configuration check

No finding. Read `check.rs`, `config/vars.rs`, `config.rs` and `main.rs`.

- A normal start runs the check before `Config::from_env`, and `build`
  connects to Postgres and migrates only after that
  (`main.rs:44-48`, `app.rs:193-217`); every later fallible step of
  `build` (provider, sizes, signer, storage, push, GitHub, prices) is
  repeated in `whole_config_checks`, so a configuration the check passes
  does not stop after the migrations.
- Values: every message is scrubbed of every set value (secrets of 4
  characters up, others of 8 up), and the sources that could quote a value
  are replaced with fixed text (sqlx, the GitHub key, Daytona's parser
  tails). The vars tests compare the list with what the code reads in both
  directions and with `.env.example`; I also compared the names by hand:
  76 in each, no difference.
- Small: during a normal start the check builds the push sender, so
  "push notifications are on" is logged twice; and the `cron` feature's
  text says the sweep "has no in-process timer", which the fixer's timer
  will make untrue.

## 3. The cron script and the control plane's image

### K1. The secret reaches the server as statement text (low)

Confirmed by reading `scripts/install-cron.sh:94-99` and
`scripts/cron/install.sql:21-27`.

The script keeps the secret off psql's command line, but `:'nanode_secret'`
is interpolated by psql into `select vault.update_secret(id, '…')`, so
the server receives the secret inside the SQL text. It is then in
`pg_stat_activity.query` while the statement runs, and in the Postgres
log if the statement fails (`log_min_error_statement` is `error` by
default) or if statement logging or pgaudit is on; Supabase keeps those
logs in its log explorer. `pg_stat_statements` normalises constants, so
it is not there; the jobs' text, `cron.job_run_details` and
`net._http_response` hold no secret (checked: the jobs read Vault each
run, and the response table holds only the answer).

Smallest fix: send the two values as bind parameters (psql 16's `\bind`:
`select vault.update_secret(id, $1) from … \bind :'nanode_secret' \g`),
which keeps them out of the statement text and out of error logs
(`log_parameter_max_length_on_error` is 0 by default).

### K2. `http://` is accepted for the cron target (note)

`install-cron.sh:76-79` accepts `http://` "for a test", so the bearer can
cross the internet in clear from Supabase to the host. Refuse it unless
the host is loopback.

### Dockerfile and image build: no finding

The final stage holds only the binary on distroless `cc-debian12:nonroot`
(user 65532), both bases pinned by digest, exec-form entrypoint whose
binary handles SIGTERM; the CA bundle is a build secret and the proxy
variables are Docker's predefined build arguments, which `docker history`
does not record. `build-control-image.sh` checks user, contents, the
empty-environment `--check-config`, a start, the migrations and a clean
stop, and removes its container and database on exit.

## 4. The closed ports

### F1. The rule closes ports on the path out of the machine, not the services behind other routes (medium, suspected)

Confirmed by reading `firewall.rs:239-246` and `daytona.rs:58-67`; that it
matters depends on Daytona.

`meta skuid <agent> tcp dport {2280,22220,22222,33333} reject` refuses the
agent's own sockets to those destination ports. The same services can
also be reached by connections that are not the agent's socket to that
port:

- Daytona's preview proxy: a request from the agent to
  `https://2280-<sandbox id>.<proxy domain>` leaves on port 443 and comes
  back into the machine as an inbound connection from the proxy to 2280.
  `RESERVED_PORTS` stops Nanode signing such a URL; whether the proxy
  serves it unsigned for a `public: false` sandbox is Part 4 item 4 of the
  security pass, and the H2 check on the owner's list does not mention
  this route.
- The runner's own proxy to sandbox toolboxes, on the host or gateway
  address, reached on whatever port it listens on. Daytona issue #5147
  says the toolbox trusts that upstream to have checked access; if the
  agent can reach the upstream, the rule does not apply.

Smallest fix: add both routes to the real-account check for H2 (from the
agent user: the toolbox through the preview host, and the gateway's
listening ports); if either answers, refuse the agent's user the gateway
address and the preview domain's addresses as well.

### F2. Checked once, at start (low, suspected)

Confirmed by reading `firewall.rs:440-505`: the rules are added and read
back once. A root process that later reloads the firewall (an
`nftables.service` whose stock `/etc/nftables.conf` starts with
`flush ruleset`, a provider agent on resume) removes Nanode's table while
the agent keeps running, and nothing notices. The sandbox image installs
`nftables`; I could not tell whether anything in a Daytona VM starts it.
Fix: re-read the table on the daemon's status timer and stop the harness
(as at start) when it is gone.

### F3. What the rule breaks (note)

The rule matches the port on any destination, so the agent also cannot
reach port 2280, 22220, 22222 or 33333 on the internet (an SSH server on
22222, say). That is the price of covering the machine's own addresses
without listing them, and is worth one line in the contract. UDP and
other protocols to those ports are not refused; no Daytona service is
known to listen on them. Otherwise it fails closed in every branch I
read: a bad setting, no `nft`, a failed apply, a read-back that differs
(including an `nft` that prints the rule differently) all block the
harness and the terminals (`core.rs:247-250, 318-323`); root gets a
warning, as the contract says. Sockets of another uid: I found no
daemon path that connects to a local port for the agent (the forwarder
dials only the control plane, the desktop bridge only the VNC port), and
the image allows no setuid helper beyond the stock ones.

## 5. The scripts

### S1. The dev stack's run directory is a fixed name in shared /tmp (low)

Confirmed by reading `scripts/dev-up.sh:39,70-71` and `setup.sh:30,58-66`.

`RUN` defaults to `/tmp/nanode-dev`. `rm -rf "$RUN" && mkdir -p "$RUN/sb"
"$RUN/bin"` runs under `set -e`, but a failing `rm` in an `&&` list does
not stop the script. Another local user who creates `/tmp/nanode-dev`
(mode 0777) first, or between the two commands, owns the directory the
stack then writes into: they can read `fakes.env` (the fake keys) and
replace `$RUN/env`, which `scripts/setup.sh env` prints for the user to
`eval`, so they run commands as the developer. The mode of a new run
directory is also the umask's (0755). The scripts that pick their own
run directory (`check-readme.sh`, `demo.sh`) use `mktemp -d`, but
dev-up's `rm -rf` and `mkdir -p` throw that directory away and make it
again the same way.

Smallest fix: `mkdir -m 700 "$RUN"` without `-p` after the `rm`, failing
when it exists, and refuse a run directory not owned by the user
(`[ -O "$RUN" ]`); default to `$XDG_RUNTIME_DIR/nanode` when set.

### S2. check-readme deletes any new untracked file in the repository (low)

Confirmed by reading `scripts/check-readme.sh:149-156`.

At the end it removes every untracked, non-ignored file that appeared
in the repository during the run, whoever made it. The run takes tens of
minutes; a file the developer creates meanwhile is deleted without a
prompt. The loop is `for f in $(comm …)`, unquoted: a new file named
`a b` removes `a` and `b` (which may be tracked files), and a name with
`*` is expanded as a glob in the repository root.

Smallest fix: run the README's blocks with the repository copied to (or
a `git worktree` in) the work directory; failing that, remove only paths
the README's own blocks name, and read the list with `while IFS= read -r`.

### S3. `setup.sh` can print part of a secret (low)

Confirmed by reading `scripts/setup.sh:174`.

`.env` is sourced as shell with `2>&1` into the printed output. A line
whose value has an unquoted space or `;` (a database password, say)
makes bash print `line N: <rest of the value>: command not found`,
contrary to the script's "never prints a secret"; a value with `$` or a
backquote is expanded or run. Fix: read `.env` with a strict
`NAME=value` reader, or send the sourcing's stderr to `/dev/null` and
say "line N of .env is not NAME=value".

### S4. Notes on the scripts

- `dev-up.sh` `stop` kills the process group of any process whose command
  line contains `$RUN/sb/` (`pgrep -f`), so an editor or `tail` the user
  opened on a sandbox file is killed with the stack.
- `dev-up.sh` sets its `EXIT` trap only after the run directory and the
  database exist; a failure before it (the dev database not starting)
  leaves both. Its wait for the fakes (`until grep …`) has no liveness
  check and hangs if they die at start.
- The fixed fake password `pw-dev` lets any local user sign in to the
  stack and run commands as the developer through the local provider; it
  is said in the output, and a random one would cost nothing.
- `demo.sh` and `record-demo.sh`: I found nothing that prints a real
  secret; the committed `docs/reports/phase-7/demo.txt` holds no
  token-shaped text (checked by pattern: JWTs, `sb_` keys, long base64 and
  hex, query parameters).

## 6. Tests

Promises with a test that fails without them: the 5-minute `iat`; step 1's
deletions, 409s and 4403s; no secret, no proxy or git grant, no wake, no
CI trigger while deleting; the straggler thread; objects left by a lost
write; each step interrupted and carried on; two ticks at once; the old
token after completion, a new sign-in, the 24-hour sweep; the sign-in
user deleted with the admin key and kept without; another user untouched
(both e2e tests); the request limit's 429 and `Retry-After`, the
socket's upgrade and JSON messages counting, forged `X-Forwarded-For`
with and without trusted hops, the daemon socket not limited; the
firewall's parsing, rule text, read-back, fail-closed branches and the
root warning (unit), and the rule's effect per address in the image
checks.

Promises with no test:

- A daemon that reconnects while its account is being deleted is refused
  (`daemon_ws.rs:163-166`).
- A client socket that registers while the deletion starts is closed by
  the second check (`client_ws.rs:114-118`).
- Binary frames are not counted; the model and git proxies and the
  webhook are not limited (only `exempt()` is unit-tested); a request
  refused by the limit does nothing.
- The cron routes not being limited: `over_the_limit_is_429…` checks
  them under the test's address limit of 100 000 a second, so it would
  pass if they were limited by address.
- The ports rule under a running daemon: the Daytona fake rewrites
  `NANODE_FIREWALL_CLOSED_PORTS` to empty (`fakes/daytona/toolbox.rs:84-92`),
  so no fake-based test runs a daemon with the rule in place; only the
  image checks (`nanoded firewall` in a container) add it. Nothing tests
  that the harness reaches the forwarder with the rule in place.
- Step 1's sockets being closed when the client hangs up during
  `DELETE /v1/me` (A3), and writes racing the request (A2): no test,
  which is how both went unnoticed.

## Not covered

I did not run anything. I did not read `check/tests.rs` beyond its test
names and assertions on values, the fakes beyond the admin route,
`build-sandbox-image.sh` beyond its new checks, or the iOS track. I did
not follow the GitHub link flow's own locking further than A2 needed.

## Count

| Severity | Count | Findings |
|---|---|---|
| High | 0 | |
| Medium | 2 | A1, F1 |
| Low | 10 | A2, A3, A4, R1, R2, K1, F2, S1, S2, S3 |
| Notes | 7 | A5, R3, R4, K2, F3, S4, and section 2 |

Medium and higher, one line each:

- **A1.** The account-deletion step of the tick runs inline and serially
  with storage and Auth calls and no backoff, so one stuck or slow
  deletion slows or stops the reaper for every user, keeps the service
  awake, and an unbounded object-deletion loop can hang it.
- **F1.** The closed-ports rule only refuses the agent's own sockets to
  those ports; the same Daytona services may be reachable through the
  preview proxy or the runner's proxy, which no check covers yet.
