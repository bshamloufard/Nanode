# Phase 5: screen

The agent gets a screen when a task needs one: a virtual display started on
demand, a visible browser it drives by element, mouse and keyboard as the
fallback, a recording it can send as proof, and a live view the user can
watch and take over.

Not built here: the app's desktop screen (decision 0001; it is in the iOS
handoff). The backend half of "the user takes control from the phone" is
built and tested through the API and the command-line client.

## The pieces and who builds them

| Piece | Crate or path | Spec |
|---|---|---|
| Desktop in the daemon: display, window manager, VNC with a web port, control hand-over, `desktop.state` | `crates/nanode-daemon` (`desktop`), `images/sandbox` | [p5-desktop.md](p5-desktop.md) |
| Browser and pixel tools, `record_screen` | `extensions/nanode`, `crates/nanode-daemon` (`browser`, `screen`, `record`, socket methods) | [p5-tools.md](p5-tools.md) |
| Artifacts with bytes, live view and control in the control plane | `crates/nanode-control` (`artifacts`, `api`, `daemon_ws`), `crates/nanode-sandbox` (local `expose_port`) | [p5-control.md](p5-control.md) |
| The video test and the take-control test | `crates/nanode-e2e`, `crates/nanode-cli` | [p5-e2e.md](p5-e2e.md) |

The first three are built at the same time in separate worktrees.

## The contracts

`daemon-protocol.md` (`desktop.start`, `desktop.stop`, `desktop.control`,
`artifact.begin`, `artifact.commit`, `artifact.link`, Quotas, Codes),
`client-protocol.md` (the artifact URL endpoint, "Live view", the desktop
endpoints, `caught_up.desktop`), `events.md` (`artifact.created`,
`desktop.state`), `harness-pi.md` ("Extension and skill": `browser_*`,
`screen_*`, `record_screen`), `sandbox-provider.md` (`expose_port`,
`LiveViewKind`, revocation) and decision 0011 are the design.

## Rules that cut across the pieces

- **On demand.** No display, browser or recorder process exists until a
  tool or a live-view request needs one, and all of them stop when the
  thread pauses. An idle account still runs nothing (phase 3).
- **The screen is the agent's user's.** The display, the browser and the
  recorder run as the agent user. The daemon (root) starts and stops them
  and never reads a path they control.
- **Live view is the provider's signed URL**, scoped to the desktop's web
  port, short-lived, and revoked when the desktop stops or the thread
  leaves `active`. The control plane never proxies pixels.
- **One holder.** Either the agent or the user holds the keyboard and
  mouse. While the user holds them the agent's input tools are refused with
  a message that says why, and its screenshots still work.
- **What the page says is data.** Text read from a page or a screenshot is
  returned to the model as tool output and never acted on by the daemon.
- **Artifacts are private.** Bytes go up through a signed URL for one key,
  come down through a signed URL made per request for the thread's owner,
  and the storage path is never in an event.

## What already exists

- The contracts above were written in phase 0 and are the design. Where
  one is silent or wrong, say so in your report; do not work around it.
- **Push.** Phase 4's sender already pushes for an `artifact.created`
  whose kind is `video` or `pull_request` (`push::kind_of`). Nothing more
  is needed than appending the event.
- **Stored bytes.** The storage meter counts what
  `store.storage_changed` is told. Artifact bytes are stored bytes.
- **Rules from phase 4 that a test daemon must respect** (decision 0017):
  a `turn.started` must name an input that is owed a turn; a thread has at
  most four model calls in flight.
- **Object storage** (`ObjectStore`, signed PUT for one size, signed GET)
  and the rules of decision 0016: no storage call inside a database
  transaction; nothing signed is stored.
- **`crates/nanode-daemon/src/desktop.rs`** was written first as the seam
  between the desktop and the tools: `Desktop::ensure`, `Desktop::holder`,
  `Desktop::input`. The core holds the one `Desktop` (`Core::desktop`).
- **Programs on the build machine**: `Xvfb`, `openbox`, `x11vnc`,
  `websockify` with noVNC's pages in `/usr/share/novnc`, `xdotool`,
  `xdpyinfo`, `scrot`, ImageMagick's `import`, `ffmpeg`, `ffprobe`, and a
  Chromium at `/opt/pw-browsers/chromium` (a directory; find the binary in
  it). The daemon takes the browser's path from `NANODE_CHROMIUM_BIN` when
  set and otherwise looks on `PATH` for `chromium`, `chromium-browser` and
  `google-chrome`. Tests run as root, and a user `nobody` exists for
  tests of the agent user.

## The exit tests

All three are fake-only for the vendors and real for the screen: a real X
display, a real Chromium, a real ffmpeg and a real VNC server run on the
test machine (the local provider), which has them installed.

`cargo test -p nanode-e2e the_agent_sends_a_video`: a thread on a
repository holding a small web page. The scripted agent starts a local web
server, opens the page in the browser, changes the page's source, reloads,
checks the new text by element, records the screen while it does so, and
publishes the video. The test fetches the artifact through the API and
checks with `ffprobe` that it is H.264 in MP4, of the expected length and
size, and that a frame taken from it differs before and after the change.

`cargo test -p nanode-e2e the_user_takes_control`: with the desktop
running, the client asks for a live view and gets a URL that answers; the
test connects to it as a VNC client, takes control through the API, types
into a window, and the agent's next screenshot shows the typed text; while
the user holds control the agent's click is refused; after hand-back it
works; when the thread pauses the URL stops answering.

`cargo test -p nanode-e2e nothing_runs_without_a_screen_task`: a thread
that never uses a screen tool starts no display, browser or recorder; one
that did has none left after it pauses.
