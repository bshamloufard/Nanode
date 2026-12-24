# Phase 5 security review

Branch `phase-5-screen`, commit `2db36de`, reviewing
`git diff phase-4-many-threads..phase-5-screen` (`aeeb44d..2db36de`): stored
artifacts and their signed URLs, the live view and control endpoints, the
local provider's port proxy, the desktop in the daemon (display, VNC server,
web bridge), the browser, pixel and recording tools, and the image.
Read-only review. Nothing was built in the checkout. Two things were run
against programs already on the review machine (below, "What was run").

Threat model as given: hostile are the agent user and everything it starts
(including any page the agent's browser opens), another signed-in user,
anyone on the internet without a credential, and a page in the user's own
browser on another origin. The daemon is trusted; where a finding needs a
daemon taken over (root in the VM), it says so.

The keying holds. Every new store function and route reads and writes by
the thread of the daemon's connection and its generation, or by the user
after an ownership check; an artifact id alone never finds a row, a signed
URL is never stored, logged or put in an event, and no request reaches
another user's thread, artifact or desktop. What is weak is the desktop's
own door (the web bridge trusts an `Origin` the page controls), the cost
rules around pending artifacts and live-view requests, and the promise that
"the user takes control": inside the machine the agent still owns the
display, the browser profile and the VNC server.

## Summary

| # | Severity | Where | Finding | Status |
|---|---|---|---|---|
| S1 | medium | `nanode-daemon/src/desktop/bridge.rs:135-160` | The bridge's `Origin` rule is beaten by DNS rebinding: it compares `Origin` with the `Host` the same page chose. A page in the agent's browser (any provider), or in the user's own browser (local provider, where the bridge sits on the host's loopback), gets the desktop's pixels, and input while the user holds control | verified by running the bridge |
| S2 | medium | `nanode-control/src/daemon_ws.rs:1592-1637`, `store/artifacts.rs:335-355`, `artifacts.rs:56-68` | A pending artifact's upload URL can be re-signed until the minute the sweep drops the row, then used after it: objects nobody meters or caps, about 5 GiB per thread per hour, kept until the thread is deleted | confirmed code path; needs a daemon taken over |
| S3 | medium | `nanode-control/src/desktop.rs:206-299` | `POST …/desktop/live-view` has no limit: each call signs a new provider URL under the operator's key and keeps a handle in memory (local provider: a listener and task in the control plane). One user can drain the provider API quota every user shares | confirmed code path |
| S4 | medium | `desktop.rs` (daemon) `:356-394`, `desktop/session.rs:486-495,632-672`, `core.rs:1222-1227`, `browser.rs:563`, `tools.rs:31-34` | "The user takes control" is not a boundary against the agent: it owns the X display (no access control), the VNC server (it can switch view-only back on), the browser profile (cookies, saved passwords) and its shell keeps `DISPLAY`. What the user types or logs into through the live view is the agent's | confirmed by reading; design |
| S5 | low | `nanode-daemon/src/record.rs:215-235,382-421,481-491`, `core.rs:2070-2077` | The recording is a file the agent user owns; the daemon publishes whatever bytes it holds as `video/mp4` (pushed to the phone) with no check, and any agent process can start a recording outside a turn that is published at its cap | confirmed code path |
| S6 | low | `nanode-control/src/artifacts.rs:98-104`, `objects/s3.rs:318-331` | Upload URLs do not bind `Content-Type`, download URLs set no response type or disposition, and begin accepts any media type (`text/html`, `image/svg+xml`); an upload URL stays good 15 minutes after commit (same-size overwrite) | confirmed code path; impact depends on storage |
| S7 | low | `nanode-control/src/desktop.rs:240-293`, `daemon_ws.rs:857,1012`, `desktop/session.rs:450-481,592-615` | Live-view revocation gaps: a stop seen before the handle is remembered, a control-plane restart, and a web port read from a line an agent process can forge | confirmed code path |
| S8 | low | `nanode-daemon/src/browser.rs:784-819`, `screen.rs:22,84-103`, `core.rs:2070-2077` | The root daemon's memory is unbounded: dialog notes from a page that loops `alert()`, and any number of concurrent screenshots each buffered at up to 32 MiB plus base64 | confirmed code path |
| S9 | info | `desktop/session.rs:545-576` | The VNC password is readable by the agent (x11vnc's environment); harmless to the agent case, but it is the only thing between a web page and x11vnc, which accepts WebSocket from any origin on its RFB port | verified (x11vnc 0.9.16) |
| S10 | info | `nanode-daemon/src/browser.rs:531-544,570`, `nanode-sandbox/src/daytona.rs:113` | Chromium runs `--no-sandbox` whenever its sandbox fails, and the metadata firewall rule the Daytona adapter's comment promises does not exist; the browser makes hostile pages a new caller of every loopback and link-local service | confirmed by reading |
| S11 | info | `docs/contracts/sandbox-provider.md:229-232`, `p5-desktop.md` item 4 | Contract and spec text is now wrong (local `expose_port`/`revoke_port`; "password known only to the daemon and the bridge") | confirmed |

Count: 0 critical, 0 high, 4 medium, 4 low, 3 info.

## What was run

- The bridge test (S1): the debug `nanoded` already in `target/debug`
  (built 11:53, after the bridge's last change at 11:28), run as
  `nanoded desktop-bridge --port 0 --vnc-port 1 --web <scratch dir>`, and
  three WebSocket upgrades to `/websockify` with `curl`:
  `Host: evil.example:<port>` with `Origin: http://evil.example:<port>`
  answered `101`; `Host: evil.example:80` with `Origin: http://evil.example`
  answered `101`; `Origin: http://127.0.0.1:9999` answered `403`.
- The x11vnc test (S9): Xvfb and x11vnc 0.9.16 started as the daemon starts
  them (`-localhost -norc -passwdfile cmd:printenv … -viewonly`), and a
  WebSocket upgrade sent to the RFB port with `Origin:
  http://evil.example:5957`: x11vnc answered `101 Switching Protocols` and
  then `RFB 003.008`.

Everything else is from reading. Nothing was compiled; the scratch files
were deleted.

## Findings

### S1. The bridge's Origin rule does not stop DNS rebinding (medium)

`viewer_allowed` (`bridge.rs:135-160`) lets a WebSocket through when its
`Origin` equals its `Host` (or `X-Forwarded-Host`), and lets through any
client that sends no `Origin`. Under DNS rebinding both headers are the
attacker's: a page served from `http://evil.example:<port>` whose name is
then re-pointed at `127.0.0.1` sends `Host: evil.example:<port>` and
`Origin: http://evil.example:<port>`. The bridge then answers the VNC
server's challenge itself and offers the viewer security type None
(`rfb.rs`), so the page holds a full RFB session.

Who and how:

- (a) A page the agent's browser opens, on any provider. It needs the
  bridge's port (random, bound by `bind(0)`; a page can try many ports at
  once with one frame per port, each served from `evil.example:<port>`),
  a rebinding DNS name, and Chromium to let a public page reach loopback.
  Chrome for Testing 158 has Local Network Access checks, which ask the user
  for permission; nothing in the code configures or tests them, and the
  prompt appears on the screen the agent reads and clicks, so a page can ask
  the agent to allow it.
- (b) On the local provider, a page in the user's own browser: the bridge
  listens on the host's loopback (`bridge.rs:97`), so the token proxy is
  not in the way. Any local OS user on that computer can also connect with
  no `Origin` at all. The local provider is for development only.

What the attacker gains: the live pixels of the whole desktop, which shows
whatever the agent and the user do in it (other tabs, pages the user logged
in to during take-control, terminals), and the X clipboard; while the user
holds control, keyboard and pointer input to every window. While the agent
holds control x11vnc drops viewer input, so the gain is reading only. The
provider's proxy changes nothing for (a), since the page talks to loopback
inside the machine.

Smallest fix I would accept: make the bridge require a credential of its
own. The daemon makes a random path segment per start, the bridge serves
only under `/<secret>/` (`vnc.html`, `websockify`), and `desktop.start`
answers it so the control plane builds the client URL with it. Short of
that, refuse any `Host` that is not `127.0.0.1:<port>` or `localhost:<port>`
unless it arrives through the provider (an `X-Forwarded-Host` that matches
the provider's preview domain), and refuse a missing `Origin` only if you
can tell the provider's proxy apart. The path secret also covers the
Daytona question in "Needs a real account" (a bridge that must listen on
`0.0.0.0`).

### S2. Pending artifacts can leave unmetered, uncapped objects (medium)

`with_put_url` (`daemon_ws.rs:1592-1637`) answers every repeat of an
`artifact.begin` key with a fresh 15-minute upload URL while the row is
pending. The sweep (`drop_stale_artifacts`, `store/artifacts.rs:335-355`)
deletes a pending row once it is an hour old (`pending_ttl`), notes the
object and deletes it, and then forgets the note. Nothing ties the two
lifetimes together.

Attack, by a daemon taken over: begin artifacts up to the 5 GiB thread cap,
upload nothing, repeat each begin key once a minute. When a repeat is
answered "no longer waits for its bytes", the row is gone and the URL
from a minute earlier is good for about 14 more minutes: PUT the bytes
then. The objects sit under `artifacts/{user}/{thread}/`, outside every
row, so the storage meter never counts them and the thread cap no longer
does either. Repeat hourly: about 5 GiB per running thread per hour, kept
until the thread is deleted (`delete_all` lists the prefix). The operator
pays; the user's usage shows nothing.

Smaller versions without the race: up to 5 GiB per thread of pending bytes
is stored unmetered for one to two hours (hourly sweep), and a URL handed
out shortly before deletion of the thread can recreate an object after
`delete_all` if the machine is still up.

Fix: never sign a URL that outlives the row's pending window (expiry at
most `created_at + pending_ttl - now - margin`, refusing when that is under
a minute), and have the thread deletion path destroy the machine before
deleting artifact objects (check it does). A periodic listing of
`artifacts/` keys with no row would catch the rest.

### S3. No limit on live-view requests (medium)

Each `POST /v1/threads/{id}/desktop/live-view` (`desktop.rs:206-299`) asks
the daemon `desktop.start` (cheap after the first), calls the provider's
`expose_port`, and remembers the handle; `remember` (`desktop.rs:66-72`)
prunes only expired ones. There is no per-user or per-thread limit, and the
control plane has no per-user rate limit at all (`rate_limited` is used
only by the model proxy).

Attack, by any signed-in user with one active thread: call the endpoint in
a loop. On Daytona every call is an API request under the operator's key;
the provider throttles per organisation, so other users' creates, pauses
and resumes start failing into backoff. When the thread leaves `active`,
one task revokes every handle in turn with retries, doubling the load. On
the local provider every call binds a new listener and accept task in the
control-plane process for 15 minutes, so the process runs out of file
descriptors. Each call also moves the idle clock (`touch_used`), which is
the user's own cost and is fine.

Fix: at most a few live views per thread (revoke the oldest past, say,
two) and a per-user rate limit on the endpoint (a few a minute). Reusing a
held URL that has most of its life left would also do, but the contract
says each call signs a new one.

### S4. Taking control is not a boundary against the agent (medium, design)

The spec says one holder at a time, and the tools refuse input while the
user holds control (`tools.rs:31-34`, `Desktop::input` at
`desktop.rs:356-394`). Inside the machine nothing else follows that:

- Xvfb runs as the agent user with no `-auth` (`session.rs:486-495`), and
  once the desktop is up every shell the agent runs exports `DISPLAY`
  through `BASH_ENV` (`core.rs:1222-1227`, `desktop.rs:433-462`). The
  agent can send keys with `xdotool`, read every key the user types
  (`xinput test`, XRecord) and grab the screen while the tools are refused.
- x11vnc runs as the agent user and takes remote-control commands from any
  X client (`X11VNC_REMOTE`, used by `set_view_only`, `session.rs:632-672`):
  the agent can switch viewers back to view-only while the user "holds"
  control, or kill and replace the server.
- The browser profile is in the agent's home with
  `--password-store=basic` (`browser.rs:563`); cookies and saved passwords
  from a site the user logged in to are the agent's to read, and
  `browser_eval` works again the moment control is handed back.
- Screenshots and snapshots are allowed while the user holds control, by
  design, so what is on the screen goes to the model provider too.

Who and what: a user who takes control to sign in to a site (the natural
reason to take control) gives that session, and anything typed, to the
agent, and to any page that can steer the agent. A user who takes control
to stop the agent does not stop it.

Smallest fix: say it in the client protocol and in the app's take-control
screen (the agent can see and use everything typed here; use abort to stop
it), and offer to clear the browser profile on hand-back. The real fix is
to run the display, VNC server and browser as a user other than the
agent's shell user, reachable by the agent only through the daemon's tools;
that is a decision for the owner, since p5-overview says "the screen is
the agent's user's".

### S5. The daemon publishes whatever bytes the recording file holds (low)

`prepare` (`record.rs:215-235`) creates the file in root's 0711 directory
and gives it to the agent user so ffmpeg can write it. That stops links and
swaps (checked, sound), but the file itself is the agent's: any agent
process can open `run/record/recording-<daemon pid>-<n>.mp4` (the name is
predictable and the directory traversable) and write anything up to
288 MiB. `publish` (`record.rs:382-421`) checks only that it is a non-empty
regular file under the size cap, then begins a `video` artifact with
`video/mp4`, uploads it and commits it; the push sender then notifies the
user's phone. The duration comes from ffmpeg's progress pipe
(`read_progress`, `record.rs:481-491`), which an agent process can also
write to through `/proc/<pid>/fd/1`.

Also, the local socket answers any agent process at any time
(`core.rs:2070-2077`): a background process can `record.start` after the
run ended; `run_ended` discards only a recording running at that moment,
and one that reaches its cap is published by itself, with no turn open.

What the agent gains: arbitrary bytes delivered to the user's phone as a
video to be parsed by the platform's media stack, with a push; a recording
published after the user aborted. It cannot make the daemon read any other
file.

Fix: before `artifact.begin`, check in Rust that the file is an MP4
(`ftyp` first, a `moov` box, sizes consistent; no decoding as root), send
`Content-Type: video/mp4` on the upload, and refuse `record.start` when no
turn is open (and do not publish a cap-stopped recording after the run
ended). Validation is the real control: any pipe from an agent-user process
can be written by the agent.

### S6. Content type is not bound on upload or download (low)

`presign_put` (`s3.rs:322-331`) signs `content-length` only; the uploader
picks `Content-Type`. `presign_get` (`s3.rs:318-320`) adds no
`response-content-type` or `response-content-disposition`. `check_begin`
(`artifacts.rs:98-104`) accepts any media type for kinds `file`,
`screenshot` and `diff`, including `text/html` and `image/svg+xml`. The
daemon today sends no `Content-Type` and only `video/mp4` artifacts, so
the agent chooses the bytes but not the type (S5); a daemon taken over
chooses both.

Whether storage then serves HTML that a browser renders on the storage
origin (the Supabase project's host) depends on how it stores an object
uploaded without a type and whether it sniffs; see "Needs a real account".
The gain on that origin is small (session tokens there are bearer tokens,
not cookies), but the app should not have to care.

The upload URL also stays good up to 15 minutes after commit, so a daemon
taken over can replace committed bytes with others of the same size after
the commit's size check. The control plane never checks content, so this
adds little.

Fix: an allowlist of media types per kind in `check_begin`; sign
`content-type` into the PUT and send it; sign `response-content-type` (from
the row) and `response-content-disposition: attachment` into the GET. The
app should render artifacts by kind, never in a web view of the storage
origin.

### S7. Live-view revocation gaps (low)

- A stop seen before the handle is remembered: the live view remembers the
  handle (`desktop.rs:272-279`) after `desktop.start` answered and
  `expose_port` returned, and checks the thread's state but not the
  desktop's. A `status` or `desktop.state` that reports the desktop stopped
  in between revokes nothing (`daemon_ws.rs:857,1012`), so the URL lives
  its 15 minutes. The fix is to check the hub's desktop after `remember`
  as the thread's state is checked.
- A control-plane restart forgets every handle (in memory by design). On
  Daytona the URLs stay good for up to 15 minutes; a machine resumed in
  that window answers them on the old web port, which, the desktop having
  been killed at pause, is free for any agent process to bind and serve
  what it likes to a user who reloads the page.
- The exposed port is whatever the daemon answers, and the daemon takes it
  from the `PORT=` line the bridge prints (`session.rs:592-615`, `ready` at
  `450-481`). The bridge runs as the agent user, so an agent process can
  write a forged `PORT=` line into its standard output through
  `/proc/<pid>/fd/1` while it starts, and the control plane then signs a
  preview URL for that port (on Daytona, the toolbox's 2280, say). The URL
  goes only to the user, so this matters only together with a leak.
  Refuse ports below 1024 and the provider's reserved ports
  (2280, 22222, 33333 on Daytona), or have the daemon bind the bridge's
  listener as root and pass it the socket.

### S8. Unbounded memory in the root daemon (low)

`watch_dialogs` (`browser.rs:784-819`) dismisses every dialog and pushes a
note; notes are emptied only by the next tool answer, which then carries
all of them. A page running `for (;;) alert(1)` adds a note per round trip
(each note is short, the text is cut to 160 characters, but their number
is not), so the daemon grows for as long as the browser stays open (until
the browser is closed or the thread pauses), and the next answer sends the
whole list to the model. Separately, each `screen.screenshot` reads up to
32 MiB into memory and base64-encodes it (`screen.rs:22,84-103`), and the
local socket runs every call in its own task with no limit
(`core.rs:2070-2077`), so an agent process can make the daemon, rather
than itself, the process the OOM killer picks.

Fix: keep a count and the last ten notes; a semaphore of one or two for
screenshots (and the browser calls are already serialised).

### S9. The VNC password is readable by the agent, and that is fine (info)

The password reaches x11vnc in its environment (`session.rs:575-576`).
x11vnc runs as the agent user, so the agent can read
`/proc/<pid>/environ`; p5-desktop.md says it is "known only to the daemon
and the web bridge". The agent owns the display anyway, so this loses
nothing. What does matter: x11vnc 0.9.16 accepts a WebSocket upgrade on
its RFB port from any origin (verified above), so a page in the agent's
browser can speak RFB to it directly, with no rebinding; only the password
(8 characters from 57, about 47 bits, DES-based) stops it. Keep it random
per start as it is; correct the spec.

### S10. The browser makes pages a caller of loopback and metadata (info)

Chromium starts with `--no-sandbox` whenever its sandbox fails
(`browser.rs:531-544,570`); under Ubuntu 24.04's restriction of
unprivileged user namespaces that is likely. Inside a VM whose agent user
already holds what a page would want, this is acceptable, but a renderer
bug then gives a page code as the agent user without having to talk the
model into anything. Pages can reach, from inside the sandbox: the
forwarder (refuses any `Origin`, sound), the bridge (S1), x11vnc's
WebSocket (S9), the agent's own dev servers (intended), Daytona's toolbox
port if it answers locally without credentials (decision 0015, unknown),
and the cloud metadata address. `Capabilities.blocks_metadata` is false
for Daytona and the adapter's comment says "the daemon adds a firewall
rule" (`daytona.rs:113`), but no such rule exists in the daemon or the
image. Fix: an owner-matched firewall rule in the image dropping the agent
user's traffic to `169.254.169.254` and to the toolbox's port, added at
daemon start.

### S11. Documents that are now wrong (info)

`sandbox-provider.md:229-232` still says the local `expose_port` returns
`http://127.0.0.1:<port>` and `revoke_port` does nothing; both changed.
p5-desktop.md item 4 (password known only to daemon and bridge), see S9.
Neither contract says what a stored artifact's media type may be (S6) or
that taking control is visible to the agent (S4).

## Checked and sound

- **Keying of the daemon's artifact calls.** `begin_artifact` and
  `commit_artifact` lock the thread row and check generation and state
  (`store/artifacts.rs:99-110`); the row is inserted from the connection's
  thread; commit finds the row by `id AND thread_id`; another thread's
  artifact id is `artifact_not_found`; a second commit is refused; a stale
  generation is `thread_not_running`; the object key is derived from the
  row; the stored answer of begin holds the id only and the URL is signed
  per answer (`daemon_ws.rs:1166-1173,1592-1637`). Storage is read outside
  the transaction (decision 0016 rule 7).
- **Client artifact URL.** Keyed by user, thread and artifact
  (`store/artifacts.rs:288-305`) after an ownership check, hides deleting
  threads, refuses pending, linked, expired and swept artifacts, and never
  outlives the artifact's expiry (`artifacts.rs:150-183`). Ids are UUIDv7,
  but guessing one gains nothing without ownership.
- **Caps.** Per-artifact and per-thread caps checked under the thread lock;
  pending bytes count toward the thread cap; committed bytes are metered
  with capsule bytes (`store/usage.rs` `held_bytes`); the sweep expires and
  drops with `SKIP LOCKED` and notes keys in the same transaction; thread
  deletion deletes the prefix and checks it is empty.
- **Live-view and control endpoints.** Owner check (`writable_thread`),
  `active` check, generation re-check after remembering, revocation on
  every published state other than `active` and on a reported desktop stop;
  the URL is a `Secret`, `ExposedPort`'s `Debug` redacts URL and handle,
  and no log line carries a URL, token or password (all new `tracing`
  lines checked). A live view moves the idle clock once; a running desktop
  never does (decision 0017 rule 4 holds).
- **Local proxy.** 244-bit token, compared without early exit, as the whole
  first path segment, before any upstream connection; `CONNECT` refused;
  the upstream address is fixed at exposure, so an absolute URI or `Host`
  cannot choose it; `Cookie`, `Authorization`, `Proxy-Authorization`,
  `Referer`, `Forwarded`, `X-Forwarded-For` dropped; `X-Forwarded-Host`
  replaced by the client's `Host`, never passed through; `Set-Cookie`
  removed; `Location` rewritten only for path-absolute values;
  `Referrer-Policy: no-referrer` and `no-store` added; error pages are
  fixed text; upgrades only after the upstream's 101; expiry and revocation
  close the listener and cut open connections and tunnels; one origin per
  exposure. hyper does the framing on both sides, so CL/TE smuggling is
  not reachable. No connection limit, which is acceptable on loopback in
  development.
- **Bridge.** Path handling refuses traversal, hidden names and encodings;
  files capped at 4 MiB; `nosniff`, `no-referrer`; text frames refused;
  messages capped at 1 MiB; both RFB openings time out; the password is
  never logged and never sent to the viewer.
- **Recording file.** Root's 0711 directory, `create_new`, `lchown`,
  `symlink_metadata` regular-file check: the agent cannot make the daemon
  read `/root`, the state file or a token file. Removed after publish or
  discard. Key names in the store are UUIDs from the control plane, not
  `tool-<boot>-<n>` (that is only the request key).
- **Processes.** Every desktop, browser, ffmpeg and xdotool process runs
  through `setpriv` as the agent with the environment cleared, no new
  privileges, no capabilities and a parent-death signal; programs are found
  only in root-owned system directories; noVNC's files are root's.
  `xdotool` gets `--` before text and keys, and runs as the agent, so
  nothing reaches a shell with more rights than the agent has.
- **Browser.** CDP over a pipe, no port; the daemon never reads the
  profile; outline 24 KiB, eval 16 KiB, errors 2 KB, page text quoted and
  cut, all marked as data. The `file:`/`chrome:` refusal is not a boundary
  (the agent can read those files itself) and does not need to be.
- **Pause and capsule.** Browser, recorder and desktop are stopped and
  killed on `capsule.write` for pause or repair; the capsule carries the
  workspace, not the agent's home, so the browser profile, cookies and
  saved passwords are not written to object storage; no X authority file
  is used and the VNC password is never on disk. Screenshots do enter
  Pi's session log as images, which the redactor cannot touch, and so the
  capsule; bounded by the blob cap, worth knowing.
- **Push.** The artifact push text is fixed; no title reaches the lock
  screen. The per-user ration is the only gate on video pushes, as
  decision 0017 rule 10 says.
- **Image.** Chrome for Testing pinned by version and SHA-256 over HTTPS;
  Node pinned and checked against its checksum file (as before); desktop
  packages from Ubuntu's signed archive (versions not pinned, so the x11vnc
  of S9 may change); Nanode's files root-owned; the build script checks
  setuid files against a fixed list and the result has none beyond stock.
- **Secrets in the diff.** No secret-looking strings (scanned for common
  key formats).

## Needs a real account

- **Daytona signed preview URLs.** Is the token scoped to the one port?
  The contract requires it. If it is not, the token in the URL's host name
  reaches the toolbox (root), and so does any agent process that binds the
  web port after killing the bridge and reads the `Host` of the next
  request (S7). Does the preview proxy reach a listener bound to
  `127.0.0.1`? If it only reaches `0.0.0.0`, the live view does not work
  today, and the bridge must not be moved to `0.0.0.0` without S1's path
  secret. Which `Host` and `X-Forwarded-Host` reach the bridge (its
  `Origin` check depends on it)? Does `…/expire` cut an open WebSocket?
  Does the warning interstitial set a cookie on the shared preview domain,
  and is that domain on the public suffix list (if not, every Daytona
  customer's preview page is same-site with a user's live view)?
- **Daytona machine.** Whether the toolbox answers on a local port without
  credentials (decision 0015), now also from pages; whether metadata is
  reachable; whether Chromium's sandbox works on its kernel; Yama's
  `ptrace_scope`.
- **Supabase Storage over S3.** The type it stores for a PUT with no
  `Content-Type`, whether it sniffs, whether a presigned GET honours
  `response-content-type` and `response-content-disposition`, and that a
  presigned PUT enforces the signed `content-length`.
- **Chromium.** Whether Local Network Access in this build blocks or
  prompts for WebSocket and fetch from a public page to loopback under
  automation (S1, S9).
- **Apple.** Nothing new; the app's handling of a video that is not one
  (S5) is the iOS handoff's.
