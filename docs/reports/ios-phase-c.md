# iOS phase C: the screen and the proof

Written 2026-12-04 by the orchestrator of the iOS track. Branch
`ios-phase-c`, on top of `ios-phase-a-b`; not pushed. **Everything here
ran against the local stand-ins only**: no real push, no live view on
Daytona and no real stored video has been tried.

## What was built

| Part | Where |
|---|---|
| The live view: asked for only while the machine panel is on screen and the thread is awake, shown in a web view with a non-persistent store that is locked to the page it was given, renewed before it expires, dropped on every way out | `ios/App/Model/MachineController.swift`, `ios/App/Screens/Machine/LiveViewScreen.swift` |
| Take control and hand back: the warning first, touches only once the backend says the user holds control, a key row and a text field that drive the desktop through the page's own noVNC modules | `ios/App/Screens/Machine/MachinePanel.swift` |
| Artifacts that open: video, image, text and diff, PDF, and Save to Files for the rest; the signed URL asked for at the tap and forgotten | `ios/App/Model/ArtifactOpener.swift`, `ios/App/Screens/Artifacts/` |
| Push: permission at the first send, the token registered with the device, a tap opens the thread, no banner for the thread on screen, no notification actions | `ios/App/Model/PushCoordinator.swift` |

What the vendor's page allowed (it is stock noVNC): its settings are
read from the URL's fragment, which never leaves the phone, so the app
asks it to scale to the panel and to start view-only; its `RFB` object
is reached by importing the page's own modules, which gives the key row
and the text field. **Not built:** a trackpad mode (noVNC has no
relative pointer) and paste from the phone's clipboard.

## The exit test

*The agent changes a web page and sends a video proving it, the phone is
notified, and the user watches and takes control from the phone.* Run by
the orchestrator on the app in the simulator, with the thread started
from the app by the script in `ios/Tests/exit-c-scenario.txt` (the
backend's own `video_prompt`, then a form the agent leaves open and
reads back five minutes later).

| Step | Result | Evidence |
|---|---|---|
| The video's card appears and a tap plays it | Pass | `artifact.created` at `seq` 29 (`video/mp4`, 6.7 s, stored); the system player showed the page before and after the change |
| The machine panel shows the agent's browser live | Pass | The form the agent opened, in the panel |
| Take control shows the warning first | Pass | "The agent still sees this machine", three lines, before any request |
| In control, typing from the phone reaches the page | Pass | The log has `desktop.state` with `control: user` at `seq` 42; the agent's own `browser_eval`, run after its wait, answered "The field says: orchestrator was here 42", which is what was typed on the phone |
| Leaving the panel returns control | Pass | `desktop.state` with `control: agent` at `seq` 43, on the back button |
| A push for the thread on screen shows no banner | Pass | `xcrun simctl push` with the thread open: nothing shown |
| A push for another thread shows a banner, and a tap opens the thread | Pass | Banner on the new-thread screen; the tap opened the thread |
| The device is registered, and removed at sign-out | Pass | One row in `devices` (sandbox, `dev.nanode.app`) after permission; none after Sign out, with the store and the artifact cache gone too; a row again, with a new token, after signing in |

Phase B's exit test was run again on this code, both ways (network cut,
app killed): pass.

## What this does not show

- **Real pushes.** `simctl push` delivers a file to the simulator; Apple
  never saw a token. The server's sending side has only met its own fake.
- **The live view on Daytona.** The local page is plain `http` on
  `127.0.0.1`. Whether Daytona's signed address carries the page's
  WebSocket, how it expires, and whether the token sits in the host name
  are untested.
- **A screenshot artifact.** Nothing on the local stack makes one; the
  image viewer was checked on sample bytes only. The same goes for PDF
  and "Save to Files".
- **Not tried:** the rate limit on asking for live views, renewing
  before expiry, and signing out while in control.
- **Not built:** scrolling to the push's `seq` after the thread opens.

## Where the backend differed from the documents

- The live-view address is `http` on the local stack; the handoff says
  an HTTPS page.
- The push fixtures hold only `thread_id`, `seq` and `kind`; the `aps`
  part in the handoff's example is not in them.
- The control plane logs nothing about device registration, pushes or
  desktop control, and the fake push service cannot be asked what it
  received; the `devices` table was read directly.

## The second-agent review

A second agent, which wrote none of it, read the phase's code at commit
a28e625 against the spec, decision 0018 and handoff section 8, treating
the page in the web view as the agent's own (the vendor's proxy serves
it from the sandbox). It found no blocker unless Daytona's preview host
carries the token, which must be assumed possible.

**Found sound:** the address lives only in the panel's state and the web
view, and prints as an id; the web view's store is non-persistent;
navigation is held to the given page (frames, redirects, new windows,
other schemes and universal links are cancelled); no message handler
exists, so the page cannot reach the app; typed text and key names are
passed to the page as arguments, never spliced into script; control is
drawn from the backend's state; asking for live views cannot spin;
artifact files are named by id, their viewer is chosen from a fixed
list, and nothing is a web view; a push does nothing but select a
checked thread.

| # | Severity | What goes wrong |
|---|---|---|
| R1 | Should fix; a blocker if the host carries the token | The rule list that blocks off-origin loads was compiled into WebKit's default store, whose file holds the live view's host in plain text and is never removed; and a failed compile let the page load unprotected. Proved on macOS |
| R2 | Should fix | Take control followed at once by leaving could be applied in the other order, leaving the user in control |
| R3 | Should fix | The hand-back on leaving was sent once and forgotten: lost offline, in the background, after the server ended the session, or when the app is killed, with nothing said; control then stays the user's until the live view expires |
| R4 | Should fix, low | A visit that never showed the warning could be interactive at once, if control was already the user's |
| R5 | Should fix | A link inside a PDF artifact opened on a tap without its address being shown first |
| R6 | Note | The app-switcher snapshot could show the desktop |
| R7 | Note | A device clock well ahead of the server made the live view renew every 30 seconds |
| R8 | Note | A failed renewal while in control hid Hand back |
| R9 | Note | Artifacts were read whole into memory |
| R10 | Note | The artifact cache was cleared only at sign-out; file names for Save to Files kept control characters; a push for a thread not yet listed said it was gone |

**Could not be checked by reading:** whether Daytona's preview host
carries a token; where WebKit's default rule-list store lives on iOS;
what WebKit logs of the page's console; whether `AVPlayer` follows
remote references inside a video file; whether Xcode's export rewrites
the push entitlement from `development` for a release build.

## After the fixes

The review's findings and the five faults seen during the exit test
were fixed by the phase's implementer. "On the stack" means it was seen
working against the local stand-ins; "in code" means it was changed and
builds, and was not exercised.

| # | What was done | Shown |
|---|---|---|
| R1 | The rule list is compiled into a store under a fresh temporary directory that is deleted as soon as the list is in use; a failed compile loads nothing; at launch the identifiers earlier builds wrote are removed from WebKit's default store | On the stack: the default store's folder is empty, no temporary rule directory is left, and a search of the app's data for the live view's port finds nothing while the view is open and after it closes |
| R2 | Every control request goes through one chain, so a hand-back waits for a take-control in flight | In code; the race could not be produced by hand |
| R3 | The hand-back runs under a background task and retries with backoff until the backend says the agent holds control; the device remembers the thread it took control of (the id only) and hands back at the next launch or return to the foreground; an unconfirmed hand-back is said on screen | On the stack for the kill: the app killed in control left the log at `control: user`; relaunching handed back within seconds. The offline and background retries: in code |
| R4 | The panel is interactive only when this visit asked for control after its warning; otherwise "In control from elsewhere", with Hand back and Continue (which warns first) | On the stack |
| R5 | A link in a PDF shows its full address and opens outside the app only on a tap; only `http` and `https` are offered | On sample bytes |
| R6 | The panel's screen and the artifact viewer are covered whenever the app is not active | In code |
| R7 | Renewal is counted from when the answer arrived and cannot re-ask more often than every five minutes | In code |
| R8 | Hand back is on screen whenever the backend says the user holds control, whatever the page shows; a dropped noVNC connection becomes the panel's own "No screen right now" | On the stack |
| R9 | The text viewer reads at most the first MiB; images are downsampled; Save to Files reads lazily. **Not done:** the download itself is still whole in memory before it is written | Partly |
| R10 | The artifact cache is kept per thread and expiry, removed with the thread and swept at sign-in; file names lose control characters and are capped; a push for a thread not yet listed waits for the list; typing can be cancelled; the demo is compiled out of release builds | In code, except typing |

The five faults: the typing field has its own row above the keys; the
noVNC page's own toast, overlays and bell are hidden, and its connection
state is read once a second and shown as the panel's own; a side panel
opening resigns the keyboard, and the main panel takes no taps while it
is moved aside; scrolling the desktop with two fingers was tried on a
long page and works.

**What happens to control when the app is killed while in control.** On
the server it stays the user's until the thread's last live view ends:
by expiry (15 minutes by default, an hour at most), by a newer live
view, or when the thread goes to sleep. The page's connection closing
does not end a live view. With R3 the app hands back the next time it
runs; if it never runs again, the server's expiry is the only backstop.
That window, in which the agent has no input tools, is worth a look on
the backend (a live view could end when its last connection has been
gone for a minute).

## Still open

- The download of an artifact into memory (R9), which needs a
  file-returning download in the package.
- The push entitlement says `development`; whether Xcode's export
  rewrites it for a release build is unchecked until the first archive.
- Everything under "What this does not show".
