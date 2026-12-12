# Spec: phase C of the iOS app, the screen and the proof

iOS build plan, phase C: the desktop's live view, take control and hand
back, videos and screenshots in the thread, push notifications. One
implementer in `ios/App`; the orchestrator runs the exit test. Read
`docs/decisions/0022-ios-app-architecture.md` and
`docs/decisions/0018-screen-rules.md` first, then `docs/ios-handoff.md`
section 6 (Artifacts, Desktop), section 7 (Push) and section 8 (items 1,
2, 3, 8, 9), then `docs/contracts/client-protocol.md` for the routes.
The owner's design (the machine panel and its control bar) is the
reference for how it looks and moves.

## What

### The machine panel becomes real

- **The live view.** When the panel is on screen and the thread is
  `active`, the app asks `POST …/desktop/live-view` and shows the page
  it is given (`kind: novnc_page`) in the panel's screen area. It asks
  only then, never on a timer or while the panel is closed: each ask
  revokes the last one, and a user has six a minute (429: wait
  `Retry-After`, show nothing alarming). It asks again shortly before
  `expires_at` while the panel stays open, and after the thread wakes.
- **The URL is a credential** (handoff 8.3). It lives in memory for as
  long as the panel shows it and nowhere else: not logged, not stored,
  no share sheet, no copy, no "open in Safari", no link preview. The web
  view uses a non-persistent data store, allows no navigation off the
  page it was given (its own WebSocket and resources on that origin
  only), opens no windows, and is torn down when the panel closes.
- **What is said when there is nothing to show.** `thread_not_active`
  (the thread is asleep): say so, and that a message wakes it (the
  backend has no way to wake a thread just to look; do not send
  anything on the user's behalf). `desktop_unavailable`: say the machine
  has no screen right now. Waking and waiting for a machine: progress,
  not an error. Offline: the last state, dimmed.
- **Who holds control** is drawn from `desktop.state` and
  `caught_up.desktop` (the engine's `live` update), never from what the
  app last asked for.
- **Take control.** The first time in a session of the panel, a sheet
  says, in plain words, what handoff 8.1 requires: the agent can still
  see the screen and everything typed there; whatever you sign in to
  stays in the agent's browser; taking control does not stop the agent,
  Stop does. Only on "Take control" there does the app send
  `POST …/desktop/control {holder: "user"}`. Until the backend says the
  user holds control, touches do not reach the page.
- **While in control** the panel is the design's: the amber ring on the
  screen, "You're in control", the control bar arriving with the
  overshoot, and **Hand back** as the one primary button. Typing and
  special keys go to the desktop by whatever the vendor's page accepts;
  find out on the local stack (the page is noVNC). Build the design's
  key row and text field if the page can be driven that way; if it
  cannot, use the page's own keyboard and say so. Touch and Trackpad
  modes are built only if the page supports them without rewriting it.
- **Hand back** sends `{holder: "agent"}`. Leaving the panel (the drag
  back, the back button, the app going to the background, the thread
  changing) hands control back and drops the URL, every time.
- The panel's terminal area stays a placeholder (phase D), showing the
  newest tool line.

### Artifacts open

A stored artifact (`stored: true`) opens from its card: the app asks
`GET …/artifacts/{id}/url` at that moment, downloads the bytes with no
`Authorization` header, and shows them natively by kind and media type,
as the handoff's table says: a video in the system's full-screen player
(`AVPlayerViewController`), a screenshot in a zoomable image view,
text and diffs in a monospaced text view, a PDF in a PDF view, and
anything else as its name and size with "Save to Files". Never a web
view. The URL is used once and forgotten; the bytes may be kept in the
Caches directory by artifact id and are removed at sign-out. 404
`artifact_not_found` and a passed `expires_at` read "Expired". A linked
artifact (`pull_request`, `preview`) already shows its URL and opens
outside the app on a tap; leave that as it is.

A screenshot's or a recording's card is its picture, the width of the
timeline, with its title under it; a recording's carries a play mark and
its length. The thumbnail is made on the phone from the artifact's bytes,
fetched the same way and kept beside them in the cache under the same
expiry: a screenshot is shrunk, a recording gives a frame a second in. A
recording over 32 MiB is not fetched for its picture; its card keeps the
plate until it is opened.

### Push

- Ask for permission (alert and sound) the first time the user sends a
  message or starts a thread, not at launch. Then register for remote
  notifications, and on every launch and sign-in send the token:
  `PUT /v1/devices/{device_id}` with the token as hex, `environment`
  (`sandbox` for a debug build, `production` otherwise) and the bundle
  id. On sign-out the device is deleted before the session ends. A
  refusal by the server is not shown to the user.
- **On a tap:** read `thread_id`, `seq` and `kind` from the payload,
  check their shapes, ignore everything else, and open that thread. The
  thread subscribes from the device's own position, not the push's. No
  approval or any other action is ever taken from a notification; no
  notification actions are registered.
- **In the foreground:** a banner only when the push is about a thread
  that is not on screen. Nothing is updated from a push.
- Presence already tells the server which thread is on screen; check
  that it is sent when the panel and the thread change.

## How we will know it works

The orchestrator's exit test, on the app in the simulator against the
local stack (stand-ins): *the agent changes a web page and sends a video
proving it, the phone is notified, and the user watches and takes
control from the phone.*

1. A thread is started from the app with the script of `video_prompt`
   (`crates/nanode-e2e/tests/phase5.rs`).
2. The video's card appears in the thread; a tap plays the video.
3. The machine panel shows the agent's browser live. Take control shows
   the warning first; after it the panel says the user is in control,
   something typed from the phone reaches the page, and the log shows
   `desktop.state` with `control: user`.
4. Leaving the panel returns control to the agent (`control: agent` in
   the log) and the page is gone.
5. `xcrun simctl push` with each of the three payloads
   (`crates/nanode-proto/fixtures/client/http/push.payload__*.json`):
   a tap opens the thread; with that thread on screen no banner shows.
   The device row exists on the server after sign-in (a `PUT` answered
   204) and is gone after sign-out.

Real pushes, the live view on Daytona and a real stored video have never
run; the report says which of the above was only proven on stand-ins.

## What it must not break

Phase B's exit test (`ios/Tests/exit-test-b.sh`, both modes) still
passes. The demo (`-demoScene …`) still runs every screen on sample
data, the machine panel in both states included. The rules of handoff
section 8 hold: the two URLs are never stored, logged or shared; no
action follows from text or from a notification.
