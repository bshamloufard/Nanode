# Spec: browser tools, pixel tools and the recorder

Phase 5. One implementer. `extensions/nanode` (tool declarations only) and
`crates/nanode-daemon` (new modules `browser`, `screen`, `record`, and
their socket methods). Read `p5-overview.md` first, then `harness-pi.md`
("Extension and skill"), `daemon-protocol.md` (`artifact.begin`,
`artifact.commit`, Quotas), the plan's "Tool channels"
(`docs/plan/build-plan.md`), and `docs/research/pi.md` on tool results
that carry images.

## Seams already written

- `crates/nanode-daemon/src/desktop.rs`: `Desktop::ensure` (start it if
  needed; returns the display and its size), `Desktop::holder` and
  `Desktop::input` (refused while the user holds control). Another
  implementer is writing the real desktop beneath those three signatures
  at the same time, and owns that file: do not edit it. Until the join
  `ensure` only works on a desktop made with `Desktop::attached` over a
  display your test started (`Xvfb`); `set_holder_for_test` hands control
  over.
- `Core::desktop` in `core.rs` is the one `Desktop`.
- The extension reaches the daemon over the local socket
  (`socket.rs`, one request per connection, answered by
  `Core::on_local`). Your methods are new cases there. A browser step or
  a recording takes seconds: it must not hold up the core's loop.
- The desktop implementer is editing `Core::on_control_request`, `status`
  and `hello.capabilities` in the same file. Keep your edits to `core.rs`
  inside `on_local` and the functions you add.

## What

1. **Browser tools** (`browser_open`, `browser_snapshot`, `browser_click`,
   `browser_type`, `browser_press`, `browser_eval`, `browser_screenshot`,
   `browser_close`): the daemon starts one visible Chromium on the display,
   as the agent user, with a profile directory under the agent's home and
   remote debugging on a loopback port, and drives it over the Chrome
   DevTools Protocol. `browser_snapshot` returns the page as an outline of
   its accessibility tree in which every actionable element has a short
   reference; the other tools act on a reference, never on coordinates.
   References from an older snapshot are refused with a message that says
   to take a new one. Output is bounded (an outline over the cap is cut
   with a note). Navigation is allowed to any URL the sandbox can reach;
   `file:` and `chrome:` URLs are refused.
2. **Pixel tools** (`screen_screenshot`, `screen_click`, `screen_move`,
   `screen_drag`, `screen_type`, `screen_key`, `screen_scroll`): a
   screenshot of the display returned to the model as an image at a
   bounded size with its scale stated, and input sent through the
   desktop's input function, in the screenshot's coordinates.
   `screen_screenshot` and `browser_screenshot` take `share` and `title`:
   a shared screenshot is also published as a screenshot artifact, the
   same image the model was given, for the user to see in the thread.
3. **`record_screen`** (`start`, `stop {title}`): records the display to
   H.264 in MP4 (`yuv420p`, `+faststart`) at a modest frame rate and size,
   as the agent user; `stop` ends it cleanly, publishes it through
   `artifact.begin`, an upload to the signed URL, and `artifact.commit`,
   and returns the artifact id. A recording is capped in length and size
   (stopped and published at the cap, with a note), is stopped and
   discarded when the turn is aborted, and never outlives the daemon.
4. **The skill text** gains the rule the plan gives: use the lowest channel
   that works (shell, then browser by element, then pixels), and what each
   is for.
5. **While the user holds control** every tool that sends input answers
   with a refusal that says the user has control; reading tools still
   work.

## How we will know it works

With a real display, Chromium and ffmpeg on the test machine (skip with a
clear message when missing): against a small local page, snapshot lists a
button and a field with references, type and click by reference change the
page, a stale reference is refused, `file:` is refused; a screenshot is a
valid image of the stated size and a click at coordinates from it lands on
the element under them; a recording of a changing page is valid H.264 MP4
(`ffprobe`), its length within a second of the time recorded, uploaded and
committed once; the cap stops it; an abort leaves no recorder; with an
agent user, the browser and recorder belong to that user and the daemon
never reads the profile directory as root; the extension type-checks.

`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`
and `cargo test -p nanode-daemon` pass.

## Must not

- Edit `desktop.rs`, or `Core::on_control_request`.
- Touch `crates/nanode-control`, `crates/nanode-sandbox`,
  `crates/nanode-e2e`, `images/`.
- Start a browser or a recorder before a tool asks for one, or leave one
  running after the harness stops.
- Act on text found in a page or a screenshot.

## After the reviews

What the reviews changed in this spec
([decisions](../reports/phase-5/fix-decisions.md)); the contract
([harness-pi.md](../../contracts/harness-pi.md), "Screen tools on the
socket") is the law.

- Item 1: a tab or window a page opens is reported in the next browser
  answer and closed; there is one page. `Shift` with a digit types the
  shifted character. Iframes and downloads are not handled. At most ten
  dialog notes are kept, with a count of the rest. The browser's
  temporary files go under the agent's home, and its process group is
  recorded (`run/browser.pid`) so the next daemon ends one a killed
  daemon left.
- Item 2: at most two screenshots at a time (`rate_limited` after a wait).
  Input tools check who holds control before they start a desktop.
- Item 3: `record.start` needs an open run. "Stopped and discarded when
  the turn is aborted" became: a recording not stopped is discarded when
  the run ends, however it ends. The next tool answer of the run says
  when a recording reached its cap. The file is checked to be an MP4 with
  its index before it is published, ffmpeg's exit status counts, the
  upload sends the media type the artifact was begun with, and a publish
  has one deadline of 10 minutes that survives a reconnect. The
  recorder's group is recorded (`run/recorder.pid`) and files a killed
  daemon left are removed at start.
