# Nanode

Nanode is a cloud coding agent driven from a phone: each thread is an agent
in its own cloud machine with a desktop, which you watch, steer, and get
videos and pull requests from. This repository is the backend (control
plane, in-machine daemon, harness extension) and `nanode`, a command-line
client that speaks the protocol the phone app will. **The iOS app is not
built** ([docs/ios-handoff.md](docs/ios-handoff.md) is its brief), and
**everything here has so far run only against fakes** of the vendors.

## Try it in one command

No account and no key needed. On Linux, from a clone of this repository
(`git clone https://github.com/bshamloufard/Nanode && cd Nanode`):

<!-- check-readme
background: yes
ready: scripts/setup.sh env
timeout: 3600
-->
```sh
scripts/setup.sh
```

It checks what it needs (Rust at the version `rust-toolchain.toml` pins,
Node 22.19 or newer, Postgres, git, curl, openssl, python3; for the agent's
screen also Xvfb, openbox, x11vnc, xdotool, xprop, ffmpeg, noVNC and a
Chromium), says how to install anything missing, installs the harness's
packages, builds (10 to 30 minutes the first time), and starts the whole
system: a throwaway Postgres, fakes of every vendor, the control plane, and
sandboxes as local processes. It signs a dev user in and links them to a
fake GitHub account that owns `acme/web`. Leave it running; Ctrl-C stops it
and removes what it made. **It is for one machine you control:** its
sandboxes are plain processes with no isolation and its dev user has a
fixed password. Everything in it listens on 127.0.0.1 only, so other
computers cannot reach it, but anyone who can use this one can.

If port 8080 is taken: `scripts/setup.sh --port 18480`. If your Chromium
is not on `PATH`: `NANODE_LOCAL_CHROMIUM_BIN=/path/to/chrome scripts/setup.sh`.
`scripts/setup.sh --help` lists the rest. Run as root, every thread
carries one warning that the agent runs as root too; in the sandbox
image it is an unprivileged user.

**The fake model follows a script written in the prompt** (the
`[[nanode-fake-script … ]]` blocks below; the language is in
[crates/nanode-fakes/src/anthropic.rs](crates/nanode-fakes/src/anthropic.rs)),
**and a real model needs a key** ([Run it with your own
keys](#run-it-with-your-own-keys)). Everything around the model is the real
code.

In a second terminal, from the same directory, point your shell at the
stack (this puts `nanode` on `PATH`):

<!-- check-readme
expect: acme/web
-->
```sh
eval "$(scripts/setup.sh env)"
nanode whoami
nanode github repos
```

Five things to try, in this order (each block is one copy and paste):

**1. A pull request.** The agent commits on a branch, pushes it through
Nanode's git proxy, and opens a pull request on the fake GitHub.

<!-- check-readme
expect: agent: Opened the pull request.
expect: pull_request Add the feature
expect: +feature
timeout: 300
-->
```sh
nanode run --repo acme/web --title pr-demo 'Add a feature on a branch and open a pull request.

[[nanode-fake-script
1:
bash: git checkout -q -b nanode/demo && echo feature > feature.txt && git add feature.txt && git commit -qm "Add the feature" && git push -q origin nanode/demo
2:
tool: open_pull_request {"title": "Add the feature", "body": "Adds feature.txt."}
3:
say: Opened the pull request.
]]'
T=$(nanode threads | grep -w pr-demo | grep -oE '[0-9a-f-]{36}' | head -1)
nanode artifacts $T
nanode diff $T
```

**2. Sleep and wake.** A thread with nothing to do goes to sleep: its
machine is paused (*warm*), and later destroyed once its state is saved
(*cold*). A message wakes it. Make the idle time a minute (the least
allowed; the default is five minutes), wait, then send a message:

<!-- check-readme
expect: warm
expect: thread waking (user_message)
expect: agent: Awake again, on the same branch.
timeout: 300
-->
```sh
nanode settings set idle_to_warm_secs 60
until nanode threads | grep -w pr-demo | grep -q warm; do sleep 5; done
nanode threads
nanode send $T 'Are you still there?

[[nanode-fake-script
1:
bash: git log --oneline -1 | cat
2:
say: Awake again, on the same branch.
]]'
until nanode events $T | grep -q '^agent: Awake again'; do sleep 1; done
nanode events $T | tail -12
```

**3. A video of the change.** The agent serves a page, records its screen,
changes the page and shows it in its browser; the recording comes back as
an MP4. (This needs the screen's programs; `scripts/setup.sh` says if any
is missing.)

<!-- check-readme
expect: The status page after the change
expect: Saved
expect: vnc.html
timeout: 300
-->
```sh
nanode run --repo acme/web --title video-demo 'Make the status page say the change is done, and send me a video of it.

[[nanode-fake-script
1:
bash: echo "<body style=background:#c01010><h1>Before the change</h1>" > status.html
| nohup python3 -m http.server 8517 --bind 127.0.0.1 > /dev/null 2>&1 &
| echo $! > .server.pid && sleep 1
2:
tool: record_screen {"action": "start"}
3:
tool: browser_open {"url": "http://127.0.0.1:8517/status.html"}
4:
bash: sleep 1 && sed -i "s/#c01010/#10a010/; s/Before/After/" status.html
5:
tool: browser_open {"url": "http://127.0.0.1:8517/status.html"}
6:
bash: sleep 1
7:
tool: record_screen {"action": "stop", "title": "The status page after the change"}
8:
bash: kill $(cat .server.pid) && rm .server.pid
9:
say: The page says the change is done; the video shows it.
]]'
V=$(nanode threads | grep -w video-demo | grep -oE '[0-9a-f-]{36}' | head -1)
nanode artifacts $V
nanode artifact $V $(nanode artifacts $V | grep -w video | cut -d' ' -f1) -o /tmp/nanode-change.mp4
nanode live-view $V
```

`/tmp/nanode-change.mp4` plays in any video player. The last command prints a URL that
shows the thread's desktop live in a browser (it is a credential; it
expires within the hour).

**4. The shared terminal.** Open a terminal of your own in the thread's
machine, or attach to the agent's own shell and see the commands it ran.
Without `--exec`, `nanode term $T` is interactive; Ctrl-] leaves it running.

<!-- check-readme
expect: Add the feature
expect: Attached to terminal agent.
expect: git checkout -q -b nanode/demo
-->
```sh
nanode term $T --exec 'git log --oneline | cat'
nanode term $T --terminal agent --exec 'git status --short'
```

**5. A failing CI run wakes the thread, which pushes a fix.** A new thread
pushes a branch and goes to sleep. `nanode-dev-ci-fail` sends the signed
webhook GitHub sends when a CI run fails on that branch; the thread wakes
with the failure as its input, and the script's later steps push a fix.

<!-- check-readme
expect: agent: Pushed nanode/ci-demo.
expect: trigger (github_ci): CI failed
expect: agent: Pushed the fix.
expect: Fix the test
timeout: 400
-->
```sh
nanode settings set idle_to_warm_secs 60
nanode run --repo acme/web --title ci-demo 'Push a branch for CI.

[[nanode-fake-script
1:
bash: git checkout -q -b nanode/ci-demo && echo draft > ci.txt && git add ci.txt && git commit -qm "Add ci.txt" && git push -q origin nanode/ci-demo
2:
say: Pushed nanode/ci-demo.
3:
say: CI failed; fixing it.
bash: echo fixed >> ci.txt && git commit -qam "Fix the test" && git push -q origin nanode/ci-demo
4:
say: Pushed the fix.
]]'
C=$(nanode threads | grep -w ci-demo | grep -oE '[0-9a-f-]{36}' | head -1)
until nanode threads | grep -w ci-demo | grep -q warm; do sleep 5; done
nanode-dev-ci-fail nanode/ci-demo
until nanode events $C | grep -q '^agent: Pushed the fix'; do sleep 1; done
nanode events $C | tail -14
nanode term $C --exec 'git log --oneline origin/nanode/ci-demo | cat'
```

More: `nanode --help`; `nanode usage` (what each thread cost, at made-up
local prices); `echo nanode-dummy-1 | nanode secrets set DEMO_KEY` (a secret
every agent gets as `$DEMO_KEY`, shown as `[redacted:DEMO_KEY]` in events);
`nanode account delete` (deletes your account: every thread, its machines
and stored data, your secrets and your GitHub link; on the fake stack it
also ends the dev user, so stop and start the stack to get it back).
The stack's start-up message lists the rest. `scripts/demo.sh` starts a
stack of its own (on the first free port from 8200), runs the whole flow
above by itself and prints a transcript
([docs/reports/phase-7/demo.txt](docs/reports/phase-7/demo.txt)); it
stops that stack and removes its files at the end, or when interrupted.

### Running the backend on a Mac

The stack needs Linux (the daemon and the local sandboxes use `/proc`), so
on a Mac it runs in a Linux container under Docker Desktop. Every port it
listens on is reachable from the Mac on `127.0.0.1` at the same number, so
the URLs it hands out (signed S3 links, live views, the fake GitHub's pages)
work unchanged from the Mac and from the iOS Simulator.

```text
scripts/mac-dev-up.sh [port]     # Ctrl-C stops it; --stop from another terminal
eval "$(scripts/mac-dev-env.sh)" # in another terminal: NANODE_URL, SUPABASE_*, PATH
nanode run --repo acme/web 'Hello'
```

`scripts/mac-dev-up.sh` builds the image (`images/dev/Dockerfile`), starts
the container in the foreground and runs `scripts/dev-up.sh` in it. The
source is bind-mounted; the Linux build and the harness's Linux packages
live in Docker volumes, so the Mac's `target/` and `harness/node_modules`
are untouched. The first start builds everything (10 to 30 minutes). Once
up it signs the Mac's `target/debug/nanode` in (its state is in
`.nanode-dev/client`) and writes `.nanode-dev/app.env` (`NANODE_URL`,
`SUPABASE_URL`, `SUPABASE_PUBLISHABLE_KEY`, `DEV_EMAIL`, `DEV_PASSWORD`)
for debug builds of the iOS app; both go when it stops.
`scripts/mac-dev-env.sh` prints the settings again, with the dev user's
password, the fake GitHub's `user_session` cookie and the reaper's command
as comments. The fakes and sandboxes use ports 42000 to 42499
(`NANODE_DEV_PORTS` changes that); `NANODE_MAX_SANDBOXES` and
`NANODE_APP_LINK_URL` are passed into the stack when set. Stopping takes
about a minute, most of it Docker Desktop releasing the published ports.

## The iOS app

The app is in `ios/`: a Swift package with no interface (`ios/NanodeKit`:
the wire types, the event log, sign-in, the API, the socket and the
on-device store) under SwiftUI screens (`ios/App`). It signs in, lists
and starts threads, follows a thread through network cuts with no gaps or
repeats, shows the machine's screen and lets you take control of it, opens
the agent's videos and files, has a terminal into the machine, and holds
settings, GitHub linking, secrets and push. Decision 0022 says how it is
put together. **It has passed its tests against the local stand-ins
only**, never against the real services or on a phone; the reports say
what was and was not shown (`docs/reports/ios-phase-a-b.md`,
`ios-phase-c.md`, `ios-phase-d.md`), and
[NEEDS_FROM_OWNER.md](NEEDS_FROM_OWNER.md) says what a first real run
needs. It needs a Mac with Xcode 27 and
[XcodeGen](https://github.com/yonaskolb/XcodeGen); iOS 26 or later.

```text
(cd ios/NanodeKit && swift test)          # the package's tests, no simulator
(cd ios && xcodegen generate)             # writes ios/Nanode.xcodeproj
xcodebuild -project ios/Nanode.xcodeproj -scheme Nanode \
  -destination 'platform=iOS Simulator,name=iPhone 17 Pro' \
  -derivedDataPath ios/.build-xcode -skipPackagePluginValidation build
xcodebuild test -project ios/Nanode.xcodeproj -scheme NanodeAppTests \
  -destination 'platform=iOS Simulator,name=iPhone 17 Pro' \
  -skipPackagePluginValidation            # the app's own tests, in a simulator
```

The app's tests cover its pure parts (the terminal's two filters, the
paste gate, what is shown of a link or a long line, typed amounts). They
run from Xcode's default build folder: with `-derivedDataPath` under
`~/Documents` the test bundle does not load.

The one package from outside is the terminal emulator, SwiftTerm, pinned
to an exact version in `ios/project.yml`. It generates a source file with
a build plugin, which is what `-skipPackagePluginValidation` allows on
the command line (Xcode asks once instead).

Against the local stack (`scripts/mac-dev-up.sh` in another terminal), in
a booted simulator:

```text
set -a; . .nanode-dev/app.env; set +a
xcrun simctl install booted ios/.build-xcode/Build/Products/Debug-iphonesimulator/Nanode.app
xcrun simctl launch booted dev.nanode.app -nanodeURL "$NANODE_URL" \
  -supabaseURL "$SUPABASE_URL" -publishableKey "$SUPABASE_PUBLISHABLE_KEY" \
  -devEmail "$DEV_EMAIL" -devPassword "$DEV_PASSWORD"
```

The three addresses can also be typed on the sign-in screen (under
Server), or set as the build's defaults in `ios/Config/Local.xcconfig`
(copy `Local.xcconfig.example`; the file is not committed). `-devEmail`
and `-devPassword` exist in debug builds only. `-demoScene new` runs the
screens on sample data with no backend. `ios/Tests/exit-test-b.sh` is the
test that cuts the network mid-stream and compares what the app stored
with the server's log.

On a phone: put your Apple team id in `ios/Config/Local.xcconfig`
(`DEVELOPMENT_TEAM`), regenerate the project, open
`ios/Nanode.xcodeproj` in Xcode, choose the phone and run. Xcode signs
it. Push needs a paid Apple Developer membership; with a free Apple
account, uncomment the `NANODE_ENTITLEMENTS` line in `Local.xcconfig` to
build without it. The phone needs iOS 26 or later.

## Run it with your own keys

None of this has been run against the real services yet; the first run
with real keys will find things the fakes got wrong.
[NEEDS_FROM_OWNER.md](NEEDS_FROM_OWNER.md) is the full list and says what
each item blocks; [.env.example](.env.example) lists every setting.

> **Before you put real keys in, read this.**
>
> - **Whoever can sign in to your Supabase project can use Nanode on your
>   model key and your sandbox account.** In the Supabase project, turn off
>   open sign-ups and anonymous sign-ins. Set `NANODE_ALLOWED_USERS` to the
>   emails or user ids allowed in, comma-separated; the service does not
>   start without it (`*` lets in anyone who can sign in, anonymous
>   sign-ins excepted). An email entry is only as good as Supabase's
>   confirmation of it: keep "Confirm email" on, or list user ids. The
>   whole service runs at most `NANODE_MAX_SANDBOXES` machines at once
>   (default 20; 0 means no cap; at the cap a thread waits), and give each
>   user budgets (`nanode settings set monthly_budget_usd_micros 50000000`
>   is $50 a month; `thread_budget_usd_micros` is per thread; 0 means none).
> - **The agent asks before nothing but a push to a repository's default
>   branch**: that push is the one thing the control plane holds until you
>   approve. A branch the agent pushes runs that repository's own CI, with
>   whatever secrets and token permissions the repository gives its
>   workflows. The agent also holds every secret you stored in Nanode, and
>   has open internet access. So protect the default branch, give workflows
>   a read-only `GITHUB_TOKEN` by default, and do not store production
>   credentials as Nanode secrets.

| Account | Why | Cost (from the vendors' documentation, read 2026-12-04; the page is named where it matters) | Variables |
|---|---|---|---|
| Supabase project | Sign-in, Postgres, Storage for capsules and videos | Free: 1 GB of Storage and **at most 50 MB per file** (Supabase's "File limits" page), while Nanode stores a capsule or a video of up to 512 MiB, so on Free any larger than 50 MB fails to save; a Free project is paused after 7 days of low activity. Pro: $25 a month per organisation, with $10 of compute credits (one Micro instance); 100 GB of Storage included, then $0.021 per GB-month; files up to 500 GB, once the project's file-size limit is raised above 512 MiB (Supabase's "Billing on Supabase" and "File limits" pages) | `SUPABASE_URL`, `DATABASE_URL` (the session pooler, port 5432); for Storage `S3_ENDPOINT`, `S3_REGION`, `S3_BUCKET`, `S3_ACCESS_KEY_ID`, `S3_SECRET_ACCESS_KEY` (the service starts without these five, but then nothing is saved: a thread's work lives only as long as its machine, and there are no videos); `SUPABASE_SECRET_KEY` (optional: lets account deletion remove the sign-in too) |
| Daytona | One machine per thread: a VM (class `linux-vm`, the default), or a container if the account has no VM quota (decision 0021; see "Security, briefly" for what a container gives up) | $200 of free compute; 2 vCPU and 4 GiB is about $0.17 an hour running ($0.0504 per vCPU-hour, $0.0162 per GiB-hour, Daytona's pricing page; a separate VM price is not published), paused costs disk only. **No spend cap**: Daytona's billing page documents a prepaid wallet with optional automatic top-up, and no cap or budget alert; with automatic top-up off, the balance is the limit (inferred, not stated). Tier 1 (a verified email): 10 vCPU and 10 GiB of memory in the tier table of Daytona's limits page, 20 GiB in the same page's second table; at 4 GiB per machine, 10 GiB runs **two** machines at once. Quotas are counted per sandbox class and per region, and Daytona's troubleshooting page speaks of "a tier upgrade for VM access", so which tier gives VM quota is not stated: the dashboard's Limits page shows it. A custom domain for the control plane needs Tier 3 ($500 top-up) | `DAYTONA_API_KEY`; `DAYTONA_SNAPSHOTS` (required: the snapshot you make from Nanode's sandbox image, see "The sandbox image" below; Daytona's stock snapshots do not contain Nanode's daemon); `DAYTONA_TARGET` (the snapshot's region, `us` or `eu`); `DAYTONA_SANDBOX_CLASS` (`linux-vm`, the default, or `container`; every snapshot must be of that class, and any other value stops the service at start); `NANODE_MAX_SANDBOXES` and `DAYTONA_POOL` set to what the account holds (the default of 20 machines is far above Tier 1). `DAYTONA_ORGANIZATION_ID` is not needed: "An API key belongs to one organization" (Daytona's API keys page); the organisation id is for signing in with a JWT token (Daytona's configuration page) |
| Anthropic | The model; the key stays in the control plane | Opus 5.5: $4 per million input tokens, $20 per million output | `ANTHROPIC_API_KEY` |
| GitHub App (yours) | Clone, push, pull requests, CI webhooks | Free | `GITHUB_APP_ID`, `GITHUB_APP_CLIENT_ID`, `GITHUB_APP_CLIENT_SECRET`, `GITHUB_APP_SLUG`, `GITHUB_APP_PRIVATE_KEY`, `GITHUB_WEBHOOK_SECRET` |
| Railway | Hosts the control plane | Hobby plan $5 a month, including $5 of usage. The Free plan's services always sleep when idle (Railway's plans page), which stops the control plane's own timers, so it does not suit | `PUBLIC_BASE_URL` (the service's `https://<name>.up.railway.app` address), `PORT` |
| Apple Developer (optional) | Push notifications | A paid membership | `APNS_TEAM_ID`, `APNS_KEY_ID`, `APNS_PRIVATE_KEY`, `APNS_TOPICS` |
| None | Who may use the service | Free | `NANODE_ALLOWED_USERS` (see above), `NANODE_MAX_SANDBOXES` |
| None | Nanode's own keys | Free | `DAEMON_TOKEN_SIGNING_KEY`, `PROXY_TOKEN_SIGNING_KEY`, `CRON_SHARED_SECRET` (each `openssl rand -base64 48`), `SECRETS_ENCRYPTION_KEY` (`openssl rand -base64 32`; keep a copy) |

Where each value is found (checked against the vendors' documentation
on 2026-12-04 where a page is named; the dashboard's labels are written
from knowledge and not tried with a real account; these pages move):

- **Anthropic**: the Console, API keys.
- **Supabase**: the project's "Connect" button lists the connection
  strings (take the session pooler's, port 5432). The pooler's host can
  also be read from the Management API, `GET
  /v1/projects/{ref}/config/database/pooler` (the entry whose `pool_mode`
  is `session`); read it from there or the dashboard rather than writing
  it from the region, because the host's prefix (`aws-0-`, `aws-1-`, ...)
  differs between projects (inferred from the examples in Supabase's
  documentation). The database password is the one you chose when you
  made the project; it can be set again in the dashboard or by API (`PATCH
  /v1/projects/{ref}/database/password`, Supabase's Management API
  reference), with no downtime. Project Settings, API Keys has the
  publishable and the secret key (the Management API lists them too).
  The S3 access keys are made **only in the dashboard**: Storage,
  Configuration, S3, "New access key" (Supabase's S3 authentication page;
  no Management API call for them was found). The same page shows the S3
  endpoint and the region. Create one **private** bucket in Storage and name it in
  `S3_BUCKET`; on Pro, raise the project's file-size limit above 512 MiB
  (Storage settings, or `PATCH /v1/projects/{ref}/config/storage` with
  `fileSizeLimit`). Authentication, Sign In / Providers has "Allow new
  users to sign up", "Allow anonymous sign-ins" and, under Email,
  "Confirm email"; keep email sign-in on, because `nanode login` signs in
  with an email and a password. Sign-in tokens: a new project signs them
  with an asymmetric key (Supabase's "JWT signing keys" page), and Nanode
  checks them against the project's key set, accepting **ES256 or RS256
  only**. Check that the signing key is one of those (the `alg` of the
  keys at `https://<ref>.supabase.co/auth/v1/.well-known/jwks.json`); a
  token signed with an EdDSA key, which Supabase also offers, is refused. Leave
  `SUPABASE_JWT_SECRET` unset: it is only for a project that still signs
  with the legacy shared secret.
- **Daytona**: the dashboard's API Keys page. The key needs
  `write:sandboxes`, `delete:sandboxes` and `write:snapshots` (inferred
  from the calls Nanode makes; reads are always allowed). A snapshot
  is made from an image in a registry Daytona can pull from: a public
  image needs no credentials, a private registry is added under
  Registries (for ghcr.io, a GitHub user name and a token with
  `read:packages`).
- **GitHub App**: made from the manifest (below), GitHub returns every
  value once. Made by hand, its settings page shows the App ID and the
  Client ID and has "Generate a new client secret" and "Generate a
  private key" (a `.pem` file). The slug is the last part of the App's
  public address, `https://github.com/apps/<slug>`.
- **Apple**: Certificates, Identifiers & Profiles, Keys (an APNs key);
  the team id is in Membership details.

Then:

```text
cp .env.example .env      # .env is ignored by git; fill it in
chmod 600 .env
scripts/setup.sh          # checks .env with nanode-control --check-config
scripts/setup.sh --start  # starts the control plane here, against the real services
```

With a `.env`, `scripts/setup.sh` refuses to run unless git ignores it,
runs `nanode-control --check-config` (one line per feature: configured,
missing with the variable names, or malformed, never a value), and names
the item of `NEEDS_FROM_OWNER.md` that supplies each missing value. It
applies nothing to a database and starts nothing until `--start`.
**`--start` on your own computer is a check, not a deployment:** it shows
that the service boots with your settings and applies the migrations to
your database, but a thread's machine has to reach `PUBLIC_BASE_URL`, and
a Daytona sandbox cannot reach a laptop. Real threads need the control
plane on a public address ("The control plane's image" below). It
reads `.env` as `NAME=value` lines and never runs it as shell; the header
of `scripts/setup.sh` says which quoting it accepts, and a line it cannot
read is named by its number and the kind of thing wrong with it (for
example "space around the =" or "unbalanced quotes"), never by its
content.
`scripts/setup.sh --fake` runs the fake stack even when a `.env` exists.
Keys that are PEM files (`GITHUB_APP_PRIVATE_KEY`, `APNS_PRIVATE_KEY`) go
on one line with `\n` for each newline.

The `nanode` client reads its own three settings from its environment:
`NANODE_URL` (the control plane's address), `SUPABASE_URL` and
`SUPABASE_PUBLISHABLE_KEY` (the project's publishable key, which is
public by design; the control plane does not read it).

**The GitHub App.** It needs: webhook active at
`<PUBLIC_BASE_URL>/v1/webhooks/github` with a secret
(`GITHUB_WEBHOOK_SECRET`); repository permissions Contents read and
write, Pull requests read and write, Actions read, Metadata read; events
Pull request and Workflow run; "Request user authorization (OAuth) during
installation" on, with `<PUBLIC_BASE_URL>/v1/github/callback` as its only
callback URL and a client secret (`GITHUB_APP_CLIENT_SECRET`); "Expire
user authorization tokens" on; and a private key. The source of these
settings is [docs/contracts/webhooks.md](docs/contracts/webhooks.md).
Register it either from the manifest below, where GitHub generates the
client secret, the private key and the webhook secret and returns them
once, or by hand (Settings, Developer settings, GitHub Apps), where you
choose the webhook secret and generate the other two.

**The GitHub App from its manifest.**
[docs/github-app-manifest.json](docs/github-app-manifest.json) holds the
settings above in the form of GitHub's App manifest ("Registering a GitHub
App from a manifest" in GitHub's documentation). It has two placeholders:
`PUBLIC_BASE_URL` (the control plane's address, with no trailing slash)
and `OWNER` (in the App's name, which must be unique on GitHub and at
most 34 characters). Its `redirect_url` is `/healthz`, which only serves
to show GitHub's `code` in the browser's address bar. `public: false`
means the App can be installed only on the account that registers it, so
register it under the account or organisation that owns the repositories.

1. Make a page that posts the manifest to GitHub, and open it in a
   browser signed in to GitHub (for an organisation, use
   `https://github.com/organizations/<org>/settings/apps/new` as the
   action):

   ```text
   state=$(openssl rand -hex 16); echo "$state"
   sed -e 's#PUBLIC_BASE_URL#https://<name>.up.railway.app#g' -e 's#OWNER#<you>#' \
     docs/github-app-manifest.json | jq -c . | python3 -c 'import html, sys
   print(f"<form method=post action=\"https://github.com/settings/apps/new?state={sys.argv[1]}\">"
         f"<input type=hidden name=manifest value=\"{html.escape(sys.stdin.read().strip())}\">"
         "<button>Register the Nanode App</button></form>")' "$state" > nanode-app.html
   ```

2. Press the button, then "Create GitHub App" on GitHub's page. GitHub
   sends the browser to `<PUBLIC_BASE_URL>/healthz?code=...&state=...`.
   Check that `state` is the one printed above, and copy `code`. GitHub
   allows one hour for the whole flow.
3. Turn the code into the App's values. GitHub's example of this call
   sends no `Authorization` header. The answer holds secrets: keep it in a
   file only you can read, and delete it once the values are stored.

   ```text
   (umask 077; curl -fsS -X POST -H 'Accept: application/vnd.github+json' \
     https://api.github.com/app-manifests/<code>/conversions > app.json)
   jq -r '"GITHUB_APP_ID=\(.id)\nGITHUB_APP_SLUG=\(.slug)\nGITHUB_APP_CLIENT_ID=\(.client_id)"' app.json
   ```

   The other three come from the same file: `client_secret` is
   `GITHUB_APP_CLIENT_SECRET`, `webhook_secret` is `GITHUB_WEBHOOK_SECRET`,
   and `pem` is `GITHUB_APP_PRIVATE_KEY` with each newline written as `\n`
   (`jq -r '.pem | gsub("\n"; "\\n")' app.json`). Put them into the
   service's variables without printing them, then `shred -u app.json`.
4. In the App's settings, check what a manifest cannot set: user access
   token expiry shows as on (GitHub's default for new Apps), webhook SSL
   verification is on, and, if `webhook_secret` came back empty, set a
   webhook secret there and the same value in `GITHUB_WEBHOOK_SECRET`.
   Then install the App on the repositories Nanode may work on.

**The migrations.** The control plane applies `supabase/migrations/` to
`DATABASE_URL` itself when it starts (recorded in `_sqlx_migrations`);
there is no separate command. On a plain Postgres (not Supabase) the
`auth` schema they expect must exist first: `supabase/local/auth.sql`
creates a stand-in, for development only.

**The scheduled jobs.** While it is up, the control plane runs its
reaper every ten seconds and its sweep a minute after start and then
hourly. So that sleeping threads still move to cold when the service
itself sleeps, `scripts/install-cron.sh` creates the Supabase Cron jobs
that call `POST /internal/cron/tick` (every minute) and
`POST /internal/cron/sweep` (hourly) with `CRON_SHARED_SECRET`; each
route starts its work and answers 202 at once. Run it, with psql 16 or
newer, once the control plane has its public `https` address. It reads
three settings from its environment, and from `.env` only when asked:

```text
DATABASE_URL='postgres://…' PUBLIC_BASE_URL='https://…' CRON_SHARED_SECRET='…' scripts/install-cron.sh
scripts/install-cron.sh --env-file .env    # reads .env as setup.sh does and takes only those three
```

**The control plane's image.** `scripts/build-control-image.sh` builds
`images/control/Dockerfile` (the release binary on a small base with no
shell, as a non-root user; about 65 MB) and checks it. Railway builds from
that Dockerfile, from the repository root: point a Railway service at this
repository, set `RAILWAY_DOCKERFILE_PATH=images/control/Dockerfile` (or
`dockerfilePath` through Railway's API, `serviceInstanceUpdate`) and the
variables of your `.env` on the service, set its health check path to
`/healthz`, and set `PUBLIC_BASE_URL` to the address Railway gives it
(`https://<name>.up.railway.app`, made in the service's networking
settings or by the API's `serviceDomainCreate`). The Dockerfile has no cache mount, because Railway
accepts one only with the service's id written into it (Railway's
"Dockerfiles" page), so each Railway build compiles from nothing. The
service listens on `0.0.0.0` and the `PORT` Railway passes
(`NANODE_BIND_ADDR` changes the address). On Daytona's Tier 1 or 2 keep
that `*.up.railway.app` address: sandboxes there may only reach listed
hosts. Daytona's list (the `sandbox-network-whitelist` repository,
2026-12-01) has `railway.app` and `*.railway.app`; the file's header says
a wildcard matches subdomains at any depth, but one of its own entries
says the opposite, so the first sandbox that reaches the control plane is
what confirms `<name>.up.railway.app` is allowed. Railway cuts an HTTP
request after 15 minutes, or after 5 minutes with no data, and a request
body must finish uploading within 5 minutes; WebSockets are exempt
(Railway's "Specs and limits" page).

**The sandbox image.** `scripts/build-sandbox-image.sh` builds
`images/sandbox/Dockerfile` (Ubuntu 24.04, the toolchains, the pinned
harness, `nanoded`, the desktop programs, Chromium, ffmpeg; the users
`daytona` and `agent`) for `linux/amd64`, the architecture Daytona runs,
and checks its layout. Daytona makes a VM snapshot only from an image in
a registry or a snapshot of a sandbox, not from a Dockerfile, and the
image's reference needs a tag or a digest other than `latest`, `lts` or
`stable` (Daytona's snapshots page). Two steps:

1. The workflow [.github/workflows/sandbox-image.yml](.github/workflows/sandbox-image.yml)
   runs that script on each push to `main` that changes what the image is
   built from (or by hand, "Run workflow"), and pushes the image to
   `ghcr.io/<owner, lower case>/nanode-sandbox:<full git sha>`. Its run's
   summary shows the reference and its digest. A new package on ghcr.io
   is private: make it public in the package's settings, or add ghcr.io
   under Daytona's Registries with a token that has `read:packages`.
2. `scripts/daytona-snapshot.sh <image reference> [name]` makes the
   snapshot from it: class `linux-vm` (or `container`, run with
   `DAYTONA_SANDBOX_CLASS=container`, which then also goes on the
   control plane), 2 vCPU, 4 GB memory and 8 GB disk
   (Nanode's `medium` size; Daytona sizes a machine from its snapshot,
   and the CLI's defaults are 1/1/3), in the region `DAYTONA_TARGET`
   names (`us` or `eu`; unset, the organisation's default). It reads
   `DAYTONA_API_KEY` from the environment and never prints it, waits
   until the snapshot is active, and prints the line to set, for example
   `DAYTONA_SNAPSHOTS={"default":{"medium":"nanode-vm-0123456789ab"}}`.
   If the build fails it prints Daytona's reason and the build logs.
   Sandboxes must be made in the snapshot's region, so give the control
   plane the same `DAYTONA_TARGET`.

`DAYTONA_SNAPSHOTS` is required with the Daytona provider: Daytona's own
snapshots have no `nanoded`, so the control plane does not start without
it, and `--check-config` names it missing on its sandbox line. (Daytona's
v0 command line, now named `daytona-v0`, has `snapshot push`, but it has
no sandbox class option and so makes a container snapshot, which Nanode
refuses unless `DAYTONA_SANDBOX_CLASS=container`.)

## The repository

| Path | What |
|---|---|
| `crates/nanode-control` | The control plane: REST API, client and daemon sockets, lifecycle and reaper, model proxy, git proxy, capsules, artifacts, push, terminals, secrets, GitHub |
| `crates/nanode-daemon` | `nanoded`, in each machine: runs the harness, the desktop and screen tools, terminals, capsule save and restore |
| `crates/nanode-sandbox` | The sandbox provider interface and its adapters: Daytona and local processes |
| `crates/nanode-cli` | `nanode`, the reference client (stands in for the phone) |
| `crates/nanode-proto` | The wire contracts as Rust types, with JSON fixtures |
| `crates/nanode-fakes` | Fakes of every vendor, speaking their wire protocols |
| `crates/nanode-e2e` | End-to-end tests: the whole system in one test |
| `crates/nanode-provider-check` | The check any sandbox provider must pass |
| `extensions/nanode` | The harness extension (TypeScript): the agent's Nanode tools |
| `harness/` | The pinned agent harness (Pi) |
| `images/` | The sandbox image (and the control plane's) |
| `supabase/` | The migrations, and a stand-in `auth` schema for plain Postgres |
| `scripts/` | `setup.sh`, `dev-up.sh` (the fake stack), `dev-db.sh` (throwaway Postgres), `demo.sh`, image builds, `check-readme.sh` (runs this README's "Try it" blocks) |

Where things are written down:
[docs/architecture.md](docs/architecture.md) (how it fits together; start
here), [docs/contracts/](docs/contracts/) (the protocols, events and data
model: the law), [docs/decisions/](docs/decisions/) (why, with dates),
[docs/specs/](docs/specs/) (each task's spec),
[docs/reports/](docs/reports/) (each phase's report, reviews and demo),
[docs/research/](docs/research/) (vendor facts, each marked confirmed or
not), [docs/plan/build-plan.md](docs/plan/build-plan.md) (the plan),
[docs/engineering.md](docs/engineering.md) (the engineering rules).

## Security, briefly

Enforced by the code, whatever the model does:

- Only the people `NANODE_ALLOWED_USERS` lists can use the service at
  all, and each of them is rate-limited.
- The model key never enters a sandbox: the daemon's local forwarder swaps
  a dummy key for a short-lived proxy token; the control plane adds the key.
- Sandboxes take no inbound connections; the daemon dials out. In the
  sandbox image the agent is an unprivileged user, and the daemon blocks
  the cloud metadata addresses.
- On Daytona each thread has a machine of its own. With the default class
  `linux-vm` it is a VM with its own kernel. With
  `DAYTONA_SANDBOX_CLASS=container` ([decision 0021](docs/decisions/0021-daytona-container-sandboxes.md))
  it is a container that **shares the host's kernel** with other
  sandboxes: a fault in that kernel or in Daytona's container runtime is
  a way out of the sandbox that a VM does not offer. The service says
  which it has (`--check-config`, and the start-up log).
- No GitHub token enters a sandbox: git goes through the control plane's
  proxy, which adds a token scoped to the thread's one repository and holds
  a push to the default branch until you approve it.
- Your secrets are encrypted at rest (AES-256-GCM) and redacted from
  events (not from terminals); users are kept apart by row-level security,
  and storage is reached only through short-lived signed URLs.
- Every model call has a ledger row; what the agent does is an event in
  the thread's log, and every push GitHub accepted is recorded by the
  control plane itself (`git.pushed`), not by the agent.

Depends on the model behaving: everything else. The agent runs with every
secret of its user and open internet access, and text in a repository or a
web page can steer it; asking before it deploys or spends money is its own
choice. On Daytona, the vendor's own in-machine tools run commands as
root for whoever reaches them; the daemon's firewall refuses the agent
their ports, which has not yet been checked on a real Daytona sandbox.
The fake stack's local sandboxes have no isolation at all. Details and
known gaps:
[docs/architecture.md](docs/architecture.md) (sections 6, 11 and 13) and
[docs/reports/phase-7/security-pass.md](docs/reports/phase-7/security-pass.md).

## What is not built, and what is not verified

- **The iOS app** does not exist; [docs/ios-handoff.md](docs/ios-handoff.md)
  is its brief. The `nanode` client stands in for it.
- **No real service has been used.** The model, Daytona, Supabase (Auth,
  Postgres hosting, Storage), GitHub and Apple push have only been talked
  to as fakes written from their documentation; the phase reports list the
  guesses each fake encodes (34 for Daytona alone).
- **No real model has driven the agent.** Every agent run so far followed
  a script in its prompt.
- Not done: Sign in with Apple, a second desktop or terminal user the agent
  cannot see (decisions waiting in `NEEDS_FROM_OWNER.md`), Android, billing.
  The sandbox and control-plane images have not been deployed anywhere.
