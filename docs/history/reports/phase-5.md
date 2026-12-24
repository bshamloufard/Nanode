# Phase 5 report: the screen

## Result

**The exit tests pass against fakes only.** The model, sign-in, GitHub,
object storage, Apple's push service and the sandbox host are fakes.
Postgres, the control plane, the daemon, the Pi harness (1.7.0), git, the
X display, the window manager, the VNC server, the web bridge, Chromium,
ffmpeg and the local provider's port proxy are the real programs. Nothing
here has run in a Daytona sandbox or against real object storage. The
app's screens for this phase are not built (backend only): the
command-line client and the tests' own VNC viewer stand in for the phone.

The plan's exit test: asked to change a web page, the agent sends back a
video of the change working, and the user can take control of the browser
and type into it.

| Exit check | Result | Evidence |
|---|---|---|
| `the_agent_sends_a_video`: the agent edits a page, opens it in the visible browser, records the screen while it shows the change, and publishes the recording; the video is a valid H.264 MP4 of the right length that shows the changed page, and arrives as an artifact with a signed download; after the thread pauses nothing of the screen is left running | Pass, fakes only (in each of 6 runs) | `crates/nanode-e2e/tests/phase5.rs` |
| `the_user_takes_control`: the user opens the live view, takes control, and what they type through the viewer reaches the page; while they hold control the agent's input tools are refused; control goes back and the agent's tools work again | Pass, fakes only (in each of 6 runs) | same file |
| `nothing_runs_without_a_screen_task`: a thread that never asks for the screen starts no display, browser or recorder, and one that did leaves none after it pauses or is deleted | Pass, fakes only (in each of 6 runs) | same file |
| `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --workspace` | Pass: 786 tests, 0 failed, none skipped | the orchestrator's run. **Corrected in phase 7:** this cell first named CI as the evidence. GitHub's check had in fact failed on this branch: one capsule test fails with the runner's newer git (2.56; 2.43 here), and the run stopped at it. The fault was real and is fixed on this branch (93c60bb); GitHub's check now passes here with 804 (tests were added after this report) tests. On this branch GitHub's runner still skips the tests that need root or the screen's programs; they ran in the orchestrator's container. See the [phase 7 report](phase-7.md), "What GitHub's CI really said" |
| The eighteen end-to-end tests, repeated | Pass, fakes only: 18 of 18 in each of 3 runs one at a time and 3 runs in parallel, on the final commit | run by the orchestrator on the joined branch; every run's output kept |
| The sandbox image builds, and its checks pass | Pass: 39 checks | `scripts/build-sandbox-image.sh` |
| A live view through Daytona's signed URL; a video in real storage; a video push on a phone | **Not run.** No accounts. | |

By hand, on the local stack: [transcript](phase-5/screen-demo.txt), a
frame of the agent's video [before](phase-5/video-before.png) and
[after](phase-5/video-after.png) the change, and the
[live view](phase-5/live-view-user-typed.png) after the user typed into
the page.

## What exists now

- **A desktop in each machine, on demand.** The daemon starts an X
  display, a window manager, a VNC server and a small web bridge the
  first time the screen is asked for, as the agent user, and nothing
  before. A part that dies is started again.
- **Browser tools for the agent.** One visible Chromium driven over the
  DevTools protocol: the agent reads a page as an outline with short
  references and clicks and types by reference.
- **Pixel tools** for what the browser tools cannot reach: a screenshot
  the model can see, mouse and keyboard.
- **A screen recorder.** `record_screen` records the display to H.264 MP4
  and publishes it as a video artifact; capped at five minutes and
  256 MiB.
- **Stored artifacts.** The daemon uploads bytes to a signed URL; the
  control plane checks them, counts them toward the thread's storage,
  signs short download URLs for the owner, and deletes a video's bytes
  after 30 days. `nanode artifacts` and `nanode artifact` list and fetch
  them.
- **Live view.** `POST …/desktop/live-view` starts the desktop and
  returns a URL, signed by the sandbox provider, that shows it.
  `nanode live-view` prints it.
- **Taking control.** `POST …/desktop/control`: while the user holds
  control their mouse and keyboard reach the desktop and the agent's
  input tools are refused. `nanode control`.
- **A firewall for cloud metadata addresses**, added by the daemon where
  the provider cannot block them, with the agent not started if it cannot
  be.
- **The local provider** exposes a port through a token proxy that can be
  revoked, and pauses and ends every process of a machine, the screen's
  included.
- **The sandbox image** gains the desktop's programs, Chromium, ffmpeg
  and nftables, each checked as the agent user when the image is built.

## Reviews

Two agents that wrote none of the code reviewed it; four others fixed
what they found. Reports: [security](phase-5/review-security.md),
[correctness](phase-5/review-correctness.md). What was decided for each
finding: [fix decisions](phase-5/fix-decisions.md).

| Review | Found | Outcome |
|---|---|---|
| Security | 4 medium, 4 low, 3 notes | 9 fixed or corrected; 1 medium not changed and stated (below); 1 note partly open (the browser's `--no-sandbox` fallback) |
| Correctness | 3 medium, 11 low, 2 notes | All fixed except two browser gaps (iframes, downloads) and arm64 images, listed below |

The ones worth knowing about:

- **Medium, not changed: taking control is not private from the agent.**
  The desktop is the agent's own. While the user "has control" the agent
  can still read the screen, and its browser keeps whatever the user
  signs in to. Closing that means a second desktop under another user,
  which is a different feature. The client protocol now says plainly
  what taking control does and does not do, the iOS handoff will ask for
  a warning on that screen, and the choice is item 10 of
  [NEEDS_FROM_OWNER.md](../../../NEEDS_FROM_OWNER.md).
- **Medium: a web page could reach the live view.** The bridge decided
  who may connect by comparing two headers the page itself controls. Any
  page open in the agent's browser could have read the desktop, and
  typed into it while the user held control. The bridge now serves only
  under a long random path that is part of the signed URL.
- **Medium: uploads nobody counted.** An upload URL could be asked for
  again until just before its artifact was dropped, then used after it:
  about 5 GiB an hour per thread of objects no meter or cap saw. An
  upload URL now ends before its artifact can be dropped.
- **Medium: no limit on live views.** Each one is a call to the provider
  under the operator's key. Now two per thread and six requests a minute
  per user.
- **Medium: a desktop could start while its machine was being paused**,
  and be frozen half-started. (This was a fault in the orchestrator's own
  joining of two pieces.) A pause now ends the screen first and holds it
  off until the machine runs again.
- **Medium: on the local provider the screen's processes escaped pause
  and destroy**, because they run in process groups of their own. Each
  daemon now runs in a session the provider can reach as a whole.
- **Medium: control was never handed back.** A user who took control and
  walked away left the agent without its input tools for good. Control
  now returns when the last live view ends and whenever the desktop
  stops.
- **Low: the recording was published unchecked.** It is a file the agent
  can write, and it is pushed to the owner's phone as a video. The daemon
  now checks it is an MP4, a recording needs an open run, and stored
  artifacts may only have media types no browser runs.
- **Note: the plan's metadata block did not exist.** The provider
  contract said the daemon adds a firewall rule where the provider
  cannot; nothing did. It does now.

Found while joining and testing, not by the reviews:

- **The VNC server leaked shared memory at every pause** until the host
  had none left and no desktop could start (after about a hundred
  pauses). It now runs without shared memory, at a cost of about 1% of
  frame rate.
- **A killed browser left a directory in `/tmp`** each time. Its
  temporary files now live in the agent's home and are emptied at each
  start.
- **A pause could fail on the local provider** when a shell was starting
  a program at that instant. The stop is now retried.
- **The answer to `shutdown` could be lost** because the daemon closed
  the connection first.
- **The browser did not start on the local provider** once its temporary
  files moved to the agent's home: the path was too long for a socket
  Chromium makes there. Where the path is long the daemon now uses a
  short link to it, made as the agent user and removed with the browser.
- **A browser stop cut short by a pause left its link and its process
  record behind.** Ending a browser now cleans up however it ends.
- **The image's check of the web bridge still used the bridge's old
  interface** and failed. The check now gives the bridge its socket and
  path as the daemon does, and a new check confirms the bridge refuses to
  start without a path.
- A test of the display restart asked for the display a moment too early
  under load; the test now waits for the answer it is checking.

## Decisions made in this phase

- [0018](../../decisions/0018-screen-rules.md): nine rules for the screen.
  The principle: the desktop is the agent's own, and the only things that
  reach it from outside are a URL the owner asked for and the owner's own
  requests.
- Contract changes: `desktop.start` answers `web_path`; what the control
  plane can rely on about the desktop; stored artifacts (media types, the
  pending window); the screen tools' socket methods; live-view limits and
  what taking control means; `artifacts` columns and `storage_recounts`;
  reserved ports; the metadata firewall and its address list;
  `harness_unavailable` also means the machine could not be made safe.
- New settings: `NANODE_FIREWALL` (set by the Daytona adapter, not by the
  operator), `NANODE_CHROMIUM_BIN`, `NANODE_LOCAL_CHROMIUM_BIN`.
- One migration added for the fixes: `storage_recounts`.

## Known gaps

None hides a test that fails today.

1. **Taking control is not private from the agent** (above; decision
   0018, rule 1).
2. **A control-plane restart forgets its live views.** Their URLs end by
   themselves after 15 minutes, and control is not handed back to the
   agent until the desktop next stops.
3. **Chromium runs with `--no-sandbox` where its own sandbox cannot
   start.** Whether it can start in a Daytona sandbox is not known.
4. The fixes were not reviewed a second time. Each has a test that fails
   without it, and the whole suite was rerun.
5. The browser tools do not reach into iframes and do not handle
   downloads. A tab or window a page opens is closed, and so is one the
   user opens by hand in the live view, at the agent's next browser call.
6. An agent process that already holds the recording file open can still
   write to it after the daemon takes it over. The MP4 check limits what
   that achieves; it does not stop it.
7. An upload URL stays usable for up to 15 minutes after its artifact is
   committed, for an overwrite of exactly the same size and type.
8. During a display restart `desktop.start` can answer the old display
   number for a moment. The web port and path do not change.
9. While the agent is held back because the firewall could not be added,
   the owner can still start the desktop. An agent the owner has given
   root can remove the firewall rules.
10. On the local provider a program that makes a session of its own
    leaves its machine. Nothing Nanode starts does. Linux only.
11. The sandbox image is built for x86-64 only.
12. Not tested end to end: a publish that spans a daemon reconnect (unit
    tests only); ffmpeg ending at its cap at the instant of a stop; the
    IPv6 firewall rules with real traffic (this kernel has no IPv6).
13. The screen tests skip, with a line saying so, where the programs are
    missing, as in CI. `NANODE_REQUIRE_SCREEN=1` makes them fail instead,
    and every run reported here set it.
14. The short link for the browser's temporary files needs `ln`,
    `readlink`, `stat` and `id` in the machine. The image has them; a
    custom image without them gets a browser that fails to start, with a
    message.
15. Open from earlier phases: as listed in the phase 4 report.

## What a real account must confirm

In addition to the earlier lists:

1. **Daytona, the live view**: that a signed preview URL reaches only the
   one port; that the preview proxy reaches a listener on the machine's
   loopback, passes the secret path and carries a WebSocket; that
   expiring a URL cuts an open connection; that the three ports the
   adapter refuses (2280, 22222, 33333) are the vendor's.
2. **Daytona, the machine**: that the daemon can add its firewall rules
   there (item 11 of the owner's list), that the resolver is not one of
   the blocked addresses, and whether Chromium's sandbox starts.
3. **Object storage** (Supabase Storage over S3): that a signed upload
   enforces the signed length and media type, that a signed download
   honours the response type and attachment disposition, and that
   nothing is sniffed.
4. **Apple**: a video push on a real device.
5. **The image**: a snapshot built from it in the Daytona account.

## Subagent tokens

| Agent | Tokens |
|---|---:|
| Screen tools | 124,631 |
| Control plane | 356,058 |
| Desktop | 194,330 |
| End-to-end tests | 340,539 |
| Security review | 360,054 |
| Correctness review | 156,646 |
| Tools fixes | 338,802 |
| Desktop fixes | 211,313 |
| Control plane fixes | 322,451 |
| Firewall fix | 257,872 |
| **Total** | **2,662,696** |

Phase 0 used 2,899,600, phase 1 used 1,989,543, phase 3 used 1,975,358
and phase 4 used 2,208,300. The orchestrator's own tokens are not counted
in any of these figures.
