# Getting started

Run the whole of Nanode on one computer, with every outside service faked, then try the iOS app against it. To run it on real accounts, see [deploy.md](deploy.md).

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
Node 22.19 or newer, Claude Code, Postgres, git, curl, openssl, python3;
for the agent's screen also Xvfb, openbox, x11vnc, xdotool, xprop, ffmpeg,
noVNC and a Chromium), says how to install anything missing, installs the
harness's packages, builds (10 to 30 minutes the first time), and starts the whole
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
[crates/nanode-fakes/src/anthropic.rs](../crates/nanode-fakes/src/anthropic.rs)),
whether the thread runs Claude Code (Anthropic's models) or Pi; **and a
real model needs a key** ([Deploy with your own keys](deploy.md)).
Everything around the model is the real code.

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
([docs/history/reports/phase-7/demo.txt](history/reports/phase-7/demo.txt)); it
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

`scripts/mac-dev-up.sh` builds the image (`images/dev/Dockerfile`, with
the sandbox image's pinned Claude Code), starts the container in the
foreground and runs `scripts/dev-up.sh` in it. The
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
put together. It has been installed on a phone
pointed at the real service, but its features have been shown against the
local stand-ins only; the reports say what was and was not shown
(`docs/history/reports/ios-phase-a-b.md` to `ios-phase-e.md`), and
[NEEDS_FROM_OWNER.md](../NEEDS_FROM_OWNER.md) says what a first real run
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
screens on sample data with no backend. `ios/EndToEnd/reconnect.sh` is the
test that cuts the network mid-stream and compares what the app stored
with the server's log.

On a phone: put your Apple team id in `ios/Config/Local.xcconfig`
(`DEVELOPMENT_TEAM`), regenerate the project, open
`ios/Nanode.xcodeproj` in Xcode, choose the phone and run. Xcode signs
it. Push needs a paid Apple Developer membership; with a free Apple
account, uncomment the `NANODE_ENTITLEMENTS` line in `Local.xcconfig` to
build without it. The phone needs iOS 26 or later.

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
[architecture.md](architecture.md) (how it fits together; start
here), [contracts/](contracts/) (the protocols, events and data
model: the law), [decisions/](decisions/) (why, with dates),
[specs/](history/specs/) (each task's spec),
[reports/](history/reports/) (each phase's report, reviews and demo),
[research/](research/) (vendor facts, each marked confirmed or
not), [plan/build-plan.md](history/plan/build-plan.md) (the plan),
[engineering.md](engineering.md) (the engineering rules).
