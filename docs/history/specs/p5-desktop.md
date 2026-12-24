# Spec: the desktop in the daemon

Phase 5. One implementer. `crates/nanode-daemon` (a new `desktop` module,
`core.rs` for the three requests and `status`), `images/sandbox/Dockerfile`
and `scripts/build-sandbox-image.sh`. Read `p5-overview.md` first, then
`daemon-protocol.md` (`desktop.*`, `status`, `hello.capabilities`),
`events.md` (`desktop.state`), `sandbox-provider.md` (the desktop and
`expose_port`), `docs/research/daytona.md` (computer use, recording) and
decision 0011.

## Seams already written

- `crates/nanode-daemon/src/desktop.rs` holds `Desktop` with the three
  functions the tools call: `ensure`, `holder`, `input`. Their signatures
  are fixed. The file is yours: rewrite everything beneath them. It
  already sends input with `xdotool`; keep that or replace it. Keep
  `Desktop::attached` and `set_holder_for_test` (or say in your report
  what replaces them): the tools' tests use them until the join.
- `Core::desktop` in `core.rs` is the one `Desktop`. Remove its
  `#[allow(dead_code)]` once you use it.
- The three requests arrive as `ControlCall::DesktopStart`, `DesktopStop`
  and `DesktopControl` in `Core::on_control_request`, which today answers
  them `unknown_method`.
- Another implementer is adding the tools at the same time: new modules,
  and new cases in `Core::on_local`. Keep your edits to `core.rs` inside
  the functions you need, so the two sets of changes merge.

## What

1. **Start and stop.** `desktop.start {width?, height?}` starts, as the
   agent user, an X virtual display, a light window manager, a VNC server
   bound to loopback, and a web bridge on `web_port` serving a noVNC page
   at `/vnc.html` and RFB over WebSocket at `/websockify`; answers
   `{display, web_port}`. Repeating it answers the same without starting
   anything. `desktop.stop` stops all of it. Every process is in one
   process group the daemon can end, is restarted if it dies while the
   desktop is meant to be running, and is ended when the daemon exits, is
   told to shut down, or the harness stops for a pause.
2. **Programs are found, not assumed.** The daemon looks for the programs
   it needs at start; with any missing, `hello.capabilities` has no
   `desktop` and `desktop.*` answers `desktop_unavailable`.
3. **Control.** `desktop.control {holder}` sets who may send input. The
   VNC server accepts pointer and key events from viewers only while the
   holder is `user`; the daemon's own input methods (used by the tools in
   p5-tools.md through one function you export) are refused while it is
   `user`. Every change, start and stop appends `desktop.state`, and
   `status.desktop` carries `{running, control}`.
4. **The VNC password** is random per start, known only to the daemon and
   the web bridge, never in an event or a log: the signed URL is the
   credential. Say in your report how the page gets it.
5. **Environment for the agent's programs**: `DISPLAY` and what a browser
   needs are set for commands the agent runs once the desktop is up.
6. **The image** gains the packages (display server, window manager, VNC
   server, web bridge, Chromium, ffmpeg, fonts) and the build script checks
   each is present and runs as the agent user.

## How we will know it works

With the real programs on the test machine (skip with a clear message when
one is missing): start answers a display on which `xdpyinfo` works as the
agent user and a port where `/vnc.html` is served and `/websockify`
completes an RFB handshake; start twice gives one set of processes; stop
leaves none; killing the VNC server brings it back; a viewer's key press
reaches a window only while the holder is `user`; the daemon's input is
refused while it is `user`; `desktop.state` and `status` follow each
change; a daemon told to shut down leaves no process; running as root with
an agent user, every desktop process belongs to that user.

`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`
and `cargo test -p nanode-daemon` pass.

## Must not

- Change the three seam signatures, or `Core::on_local`.
- Touch `crates/nanode-control`, `crates/nanode-sandbox`,
  `crates/nanode-e2e`, `extensions/nanode`, or the tools' modules
  (`browser`, `screen`, `record`).
- Start any process before a request asks for the desktop: a thread that
  never asks runs none.
- Listen on anything but loopback, or leave the VNC server reachable
  without the bridge.

## After the reviews

What the reviews changed in this spec
([decisions](../reports/phase-5/fix-decisions.md)); the contract
([daemon-protocol.md](../../contracts/daemon-protocol.md), "The desktop") is
the law.

- Item 1: the bridge serves only under a secret path made per start,
  `web_path`, which `desktop.start` answers with the port: the page is
  `{web_path}vnc.html` and the socket `{web_path}websockify`. Every other
  path is refused. The daemon binds the bridge's socket itself. A part
  that dies is started again; the display server's end restarts the whole
  set, on its old display and VNC port when they are free and on free
  ones when not. The web port and path never change while it runs.
- Item 2: ffmpeg is one of the programs looked for. `hello.capabilities`
  lists `record` when the recorder can run. A start that fails answers
  `internal`, not `desktop_unavailable`.
- Item 3: control goes back to the agent whenever the desktop stops, and
  the user cannot be given control of a desktop that does not run.
- Item 4 was wrong about who knows the VNC password. It reaches the VNC
  server and the bridge in their environment, and they run as the agent
  user, so the agent can read it. It is not a boundary against the agent
  (the desktop is the agent's own, see S4 in the decisions); it keeps
  other local users and anything without the URL out.
- Item 5: the daemon writes `run/desktop.env` (`export DISPLAY=…` while
  the desktop runs, empty otherwise), which the agent's shell reads.
- A pause ends the desktop before the capsule is written and holds it off
  until the machine runs again (the contract's "Pause").
- The VNC server runs without System V shared memory (`-noshm`): killed
  outright at every pause, it left its segments behind until the host had
  none.
