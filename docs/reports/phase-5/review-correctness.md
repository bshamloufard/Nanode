# Phase 5 correctness review

Branch `phase-5-screen` at `2db36de`, diff `phase-4-many-threads..phase-5-screen`. I reviewed it mainly by reading the code, the migration, the contracts in `docs/contracts/`, the specs `docs/specs/p5-*.md` and the tests. I also ran a few focused tests (see "Tests run" at the end). This review covers correctness under failure, restart, concurrency and load. Security is covered by a separate review. Where the code and a contract differ, the contract wins unless the difference is listed as a proposed contract edit.

- "Confirmed" means I traced the faulty sequence line by line in the code.
- "Suspected" means the fault depends on timing, or on outside behaviour (a provider's proxy, ffmpeg, Chromium), that I did not check.

## Findings

### Confirmed

| # | Sev | Where | Finding | Status |
|---|-----|-------|---------|--------|
| C1 | medium | `nanode-daemon/src/core.rs:776-787` | The desktop and the browser are killed in a spawned task beside the pause capsule, not before its answer. A quick capsule answer lets the control plane pause the machine while the desktop, Chromium and ffmpeg still run. | confirmed |
| C2 | medium | `desktop/session.rs:416-424`, `browser.rs:586`, `record.rs:264`, `nanode-sandbox/src/local.rs:1118-1145`, `users.rs:175` | On the local provider, the desktop, the browser and the recorder are in process groups of their own. Pause (`SIGSTOP`) and destroy (`SIGKILL`) reach only the machine's group. Without an agent user there is no parent-death signal. Xvfb, x11vnc, the bridge, Chromium and ffmpeg outlive a destroyed machine. | confirmed |
| C3 | medium | `desktop.rs:306-343`, `nanode-control/src/desktop.rs:97-130`, `tools.rs:191-260`, `:304` | Control never returns to the agent by itself. When a live view expires or is revoked, or the phone goes away, the holder stays `user`. A `desktop.control user` sent while the desktop is stopped also survives a stop and a warm pause. The agent's input tools are then refused for good, and each refused `screen.*` call first starts the desktop. | confirmed |
| C4 | low | `record.rs:365-380`, `:326-353` | `finish()` treats any exit of ffmpeg after `q` as success (`status.map(drop)`). A recording whose ffmpeg failed at the moment of the stop is published, committed and pushed as an MP4 that may not play. | confirmed |
| C5 | low | `core.rs:2567-2584`, `record.rs:426` | Tool requests to the control plane expire after 60 s, even while the link is down. The recorder waits 120 s. A `artifact.commit` whose answer is lost is reported as failed although the artifact may be committed. A recording made during a minute offline is lost, and nothing resends it. | confirmed |
| C6 | low | `desktop/session.rs:283-327`, `:340-366`, `:193-198` | During a restart of the display server, `supervise` does not watch for a stop, and `kill_now` kills the old, dead group. A pause or stop in that window waits up to about 80 s, and the new set of processes runs into the pause. | confirmed |
| C7 | low | `nanode-control/src/desktop.rs:206-296`, `hub.rs` (`set_desktop`) | Live-view exposures can be left unrevoked. This happens when the HTTP request is dropped between `expose_port` and `remember`, when the desktop stops between `desktop.start` and `remember`, or when the control plane restarts. The hub's desktop state is not cleared when a daemon disconnects. | confirmed |
| C8 | low | `desktop.rs:328-343`, `:403-414` | `control()` reports a `running` value read before it awaits x11vnc. `gave_up` does not take the ops lock. The last `desktop.state` can then say `running: true` for a desktop that is gone. | confirmed |
| C9 | low | `record.rs:215-232`, `desktop.rs:192-199` | `run/record/` is never cleaned when the daemon starts. A daemon killed during a recording leaves a file of up to 256 MiB, under a name with the dead daemon's pid, for good. | confirmed |
| C10 | low | `record.rs:326-336`, `tools.rs:282-293`, `core.rs:1681-1685` | A recording that reaches its cap is published at once, and the agent learns of it only at its next `record.*` call. A capped recording is published (and pushed) even if the turn is then aborted. A recording not stopped is discarded at any run end, not only at an abort. | confirmed |
| C11 | low | `nanode-control/src/daemon_ws.rs:1632`, `:1689` | On a storage fault, `artifact.begin` and `artifact.commit` answer `unavailable`, which is not a daemon-protocol code. `thread_not_running` is also answered to them, though the contract lists it only for capsule requests. | confirmed |
| C12 | low | `desktop/session.rs:575-580`, `core.rs` (`on_desktop_request`) | x11vnc starts with `-autoport 5900` and restarts on the fixed port it got. Xvfb restarts on the display number it had. On the local provider, two machines on one host can take those in between, and the restart fails. Any failed start is reported as `desktop_unavailable` ("the image has no desktop"). | confirmed |

### Suspected

| # | Sev | Where | Finding | Status |
|---|-----|-------|---------|--------|
| C13 | low | `lifecycle.rs:1412-1430`, `artifacts.rs:215-231`, `store/artifacts.rs:360-368` | During a delete, `storage_cleared` writes the thread's 0-byte row while its artifact rows still exist. A sweep recount, or a capsule write, that runs before `delete_thread_row` can write a non-zero row after it. A failed recount in the sweep is never retried, so `stored_bytes` stays high until the next change. | suspected (timing) |
| C14 | low | `desktop/bridge.rs` (`viewer_allowed`) | The bridge refuses a WebSocket whose `Origin` matches neither `Host` nor `X-Forwarded-Host`. If the Daytona preview proxy rewrites `Host` and does not set `X-Forwarded-Host`, every live view on Daytona opens a page that cannot connect. Provider-check step 10 does not exercise this. | suspected (provider) |
| C15 | info | `browser.rs` | Browser gaps the agent cannot see: new tabs and popups are not followed, downloads are not handled, iframes are not in the outline, and `Shift+1` types `1`. | suspected (behaviour) |
| C16 | info | `images/sandbox/Dockerfile`, `desktop/setup.rs:51-108`, `core.rs:606-607` | The image does not build on arm64 at all. `Setup::find` does not look for ffmpeg or Chromium. The `record` capability is never sent. | confirmed (info) |

Count: 0 high, 3 medium, 11 low, 2 info. Of these, 13 are confirmed and 3 suspected.

None is high: no user work is lost and no machine holding the only copy of work is destroyed. C1 and C2 together are the most likely to show up: a paused or destroyed local machine leaves the desktop, Chromium or ffmpeg running, and the control plane says the desktop runs. C3 is the one the agent will meet in normal use with the phone app.

## Details

### C1. The pause kill races the capsule answer (medium, confirmed)

`core.rs:776-787`. For `capsule.write` with reason `pause` or `repair`, the daemon spawns a task: `timeout(2 s, tools.stop())`, then `desktop.kill_now()`, then `desktop.stop("pause")`. It then calls `ask_write` at once. The capsule write does not wait for that task.

Sequence (workspace clean, browser open):
1. The control plane sends `capsule.write {reason: pause}`.
2. The spawned task starts closing the browser (CDP `Browser.close` and a wait, up to 2 s).
3. `ask_write` finds nothing to upload and answers at once (a skip).
4. The control plane receives the answer and calls the provider's pause.
5. On Daytona (a container stop), the processes die with the container. That is harmless, but the daemon never sent `desktop.state {running: false}`, so `caught_up.desktop` and the hub say `running` until the next daemon's hello. On a provider that keeps memory, or on the local provider (`SIGSTOP`), the daemon is frozen before `kill_now` runs. The desktop parts and Chromium are in other groups (C2), so they are not even frozen: they keep running for the whole pause.
6. On resume, the task carries on and stops the desktop, so the state is right again, but late.

Also, `kill_now` misses a desktop that is in `ensure` (no session yet, `desktop.rs:253-298`) or in a display restart (C6). A start in progress finishes after the kill and leaves a running desktop.

Who notices: nobody, until the user opens the app on a paused thread and sees "desktop running", or a local host fills with Xvfb and Chromium processes. The test `a_pause_or_a_shutdown_leaves_no_desktop` waits for the `desktop.state` event, but it never checks it against the capsule answer.

Fix: for `pause` and `repair`, run the tools stop and the desktop kill and stop first, and await them, before `ask_write`. Then hold the desktop's ops lock (or a "stopping" flag that `ensure` checks) until the machine is paused, so no start slips in. The cost is at most 2 s more before the pause.

### C2. On the local provider, the screen processes escape pause and destroy (medium, confirmed)

The local provider freezes and kills a machine by signalling its process group (`local.rs:1118-1145`). The daemon puts the desktop in a group led by Xvfb (`session.rs:424`), Chromium in a new group (`browser.rs:586`), and ffmpeg in a new group (`record.rs:264`). None of them is in the machine's group. Without an agent user, `Runner::command` does not use `setpriv --pdeathsig=KILL` (`users.rs:175`), so a killed daemon takes none of them with it.

Sequence:
1. A local machine runs a desktop and an open browser.
2. The thread is deleted, or the machine is destroyed after a lost daemon. `kill_group` kills the daemon and Pi.
3. Xvfb, openbox, x11vnc, `nanoded desktop-bridge`, Chromium and any ffmpeg keep running on the host, as the user who ran the provider, for good.
4. If the same machine directory is used again, the next daemon ends the desktop group recorded in `run/desktop.pid` (`desktop.rs:192-199`). It does not end Chromium or ffmpeg, which are recorded nowhere.

Who notices: whoever runs the local provider (development, end-to-end tests, a self-hosted install), through leaked processes and display numbers taken.

Fix (smallest): the local provider signals every group whose session id is the machine's, or the daemon starts the screen processes in its own group when it detects the local provider. Also record Chromium's and ffmpeg's groups in pid files and end them at start, the way the desktop's group is ended.

### C3. Control is never handed back to the agent (medium, confirmed)

`Desktop::stop` returns early without resetting the holder when no session runs (`desktop.rs:306-315`, as its comment says). `Desktop::control` sets the holder even with no desktop (`:328-343`). The unit test `changes_of_hands_are_reported_once` asserts that. Nothing in the control plane sends `desktop.control agent` when a live view expires (15 min), when it is revoked, or when the client goes away (`nanode-control/src/desktop.rs:97-130`).

Sequence A (the common one):
1. The user opens the live view and takes control.
2. They close the app, or the 15-minute view expires.
3. The holder stays `user`. Every `screen.click/type/key/move/drag/scroll` and the browser's input methods answer `user_has_control` until the next stop or pause. The skill text tells the model to wait for the user, who is gone.

Sequence B:
1. The app sends `desktop.control user` before the desktop runs, or after it stopped.
2. The holder is `user` with no desktop. `stop` keeps it. A warm pause and resume keeps it (same daemon).
3. The agent calls `screen.click`. `tools.rs` calls `screen()` (that is, `ensure`) before `input`, so the desktop starts, and only then is the click refused.

Who notices: the agent, which reports that the user has control. The user sees nothing wrong in the app.

Fix: hand control back to the agent when the last live view expires or is revoked (the control plane sends `desktop.control agent`). Also make `stop` reset the holder in every case, and refuse `desktop.control` while the desktop is not running (or document it). In the tools, check `agent_holds` before `ensure`.

### C4. A failed ffmpeg exit can still be published (low, confirmed)

`Job::run` selects between ffmpeg exiting and a stop request (`record.rs:326`). If ffmpeg fails (display gone, disk full) at the same moment the agent stops the recording, `select!` can take the stop branch. `finish()` then writes `q` to a closed pipe, and `child.wait()` returns the failed status. `status.map(drop)` turns it into `Ok(())` (`:369`, `:375`). The same holds when ffmpeg exits non-zero on `q` or on `SIGINT`. `publish` checks only that the file exists, is not empty and is under the cap. A file without its `moov` index is uploaded, committed, announced in `artifact.created` and pushed.

Fix: in `finish()`, treat a non-success exit as an error, except the code ffmpeg uses for a clean `SIGINT` stop (255). Better still, run `ffprobe` (or check for a `moov` box) before `artifact.begin`.

### C5. Artifact requests expire after 60 s, and the recorder waits 120 s (low, confirmed)

Tool requests go through `add_request` with the 60 s `request_timeout`, counted from creation even while the link is down (`core.rs:1962`, `:2567-2584`). On expiry they are dropped and answered `internal`. They are not kept for a resend on reconnect.

- If the `artifact.commit` reached the control plane and its answer was lost, the agent is told `publish_failed`, but `artifact.created` was appended and the user got a push. The agent may record again.
- If the link is down for more than 60 s at the stop, the recording is lost, though the upload URL lasts 15 min and the begin is idempotent by key.
- `record.rs:426` waits 120 s for an answer that comes after at most 60 s, so that wait never decides anything.

Fix: keep `Purpose::Tool` requests across a reconnect, as capsule requests are, with one deadline for the whole publish. Or say in the tool's answer that the result is unknown ("may have been published") when the commit expired.

### C6. A stop during a display-server restart is late (low, confirmed)

`supervise` watches for a stop only around `wait()` and the back-off sleep (`session.rs:283-298`). `restart(Part::Display)` ends the old set and calls `Stack::start`, which can take up to 20 s per part (`READY_TIMEOUT`). During that time a stop is not seen. `kill_now` uses `shared.pgid`, which still names the old, dead group until the restart returns (`:313`). `Desktop::stop` holds the ops lock and waits for all of it.

Effect: a pause waits up to about 80 s for `desktop.stop("pause")`, and with C1 the new Xvfb set is running when the machine pauses. Nothing is left over in the end, but a `desktop.start` from a live view waits behind the lock.

Fix: `select!` on the stop signal around `restart()`, and have `kill_now` also set a flag that `Stack::start` checks between parts.

### C7. Live-view exposures can outlive the desktop (low, confirmed)

- `live_view` runs under `DESKTOP_REQUEST_TIMEOUT` (90 s). `desktop.start` can take 60 s and `expose_port` with retries several seconds more. If the request future is dropped after `expose_port` returns and before `remember`, the exposure is never revoked. On Daytona it lives until its expiry (at most 15 min). On the local provider the listener stays until expiry or until the machine is revoked.
- The `still` check after `remember` checks only the thread's state and generation, not that the desktop still runs. If the desktop gave up between `desktop.start` and `remember`, its `desktop.state` stop event revoked nothing, and the new exposure points at a closed port until expiry.
- `LiveViews` lives in memory. After a control-plane restart, nothing revokes the URLs handed out before it. The contract says live views are revoked when the desktop stops.
- `hub.set_desktop` is updated only from `status` and `desktop.state`. A daemon that disconnects, or a machine that is paused (C1), leaves the last state in `caught_up`.

Fix: run `expose_port` … `remember` in a spawned task that the HTTP timeout cannot cancel. Revoke after `remember` also when the hub says the desktop is not running. Clear the hub's desktop state on disconnect. Document that a restart leaves exposures to their expiry.

### C8. A `desktop.state` can say running after the desktop died (low, confirmed)

`control()` reads `running` under the state lock, then awaits `session.set_holder` (x11vnc `-remote`, up to 10 s, three tries), then reports `running`. `gave_up` is called from the supervisor without the ops lock (`:403-414`). If the desktop gives up during the await, `gave_up` reports `{running: false, control: agent}`, and then `control()` reports `{running: true, control: user}`. The control plane applies the last event, so the app shows a running desktop under the user's control, and the hub's state no longer revokes anything.

Fix: in `control()`, compute `running` and the holder again under the state lock after the await, or have `gave_up` take the ops lock in a spawned task.

### C9. Recording files left by a killed daemon (low, confirmed)

Files are written to `run/record/recording-<pid>-<n>.mp4` (`record.rs:225`). They are removed only by the job that made them. Nothing removes the directory's contents when the daemon starts. A daemon killed (OOM, `SIGKILL`, crash) during a recording leaves up to 256 MiB in root's `run/`, and each such crash adds another file, because the pid differs.

Fix: empty `run/record/` in `Recorder::new`, as `Desktop::with_setup` ends a leftover desktop.

### C10. What the agent hears about a recording (low, confirmed)

- At the cap (5 min or 256 MiB), ffmpeg exits 0 and the job publishes at once (`record.rs:326-336`). The agent is told only in the answer to its next `record_screen` call. Until then the model believes it is still recording.
- `on_settled` discards a recording at every run end (`core.rs:1681-1685`). The spec (p5-tools item 55) says "discarded when the turn is aborted". A model that ends its turn while a recording runs, expecting the user to look later, loses it silently.
- A recording that reached its cap is already published, so an abort after that does not discard it, and the video push has been sent.

Fix: add a note to the next tool result of the run when a recording hit its cap. Either change the spec to "discarded at the end of the run" or publish at a normal run end.

### C11. Codes the daemon does not know (low, confirmed)

`daemon_ws.rs:1632` and `:1689` answer a storage fault with `ErrorCode::Unavailable`. The daemon protocol has no `unavailable`. Its code for a fault on the answering side that may be retried with the same key is `internal`. The daemon only shows the message, so nothing breaks, but the contract is not kept. `artifact.begin` and `artifact.commit` also answer `thread_not_running` (tested in `begin_and_commit_refusals`), and a second commit gets `invalid_request "already committed"`. The contract lists neither for artifacts.

Fix: answer `internal`, and add the two codes to the contract's table.

### C12. Restarts on fixed ports and display numbers (low, confirmed)

On the first start x11vnc picks a port with `-autoport 5900`, and Xvfb a display with `-displayfd`. A restart reuses the same port and display (`session.rs:340-366`, `:578`). Inside one container this is safe. On the local provider, all machines share the host's ports and `/tmp/.X11-unix`. Another machine can take the port or display in the restart window, the restart fails, and the desktop gives up. Every failed start is answered `desktop_unavailable`, which the contract defines as "the image has no desktop". The app would then hide the desktop for a thread that has one.

Fix: on restart, let the part pick a free port or display again and record it. For start failures, answer `internal` (retryable), or add a code.

### C13. The storage meter around a thread's deletion (low, suspected)

`carry_delete` deletes the artifact objects, then the capsules, whose deletion writes the 0-byte storage row (`storage_cleared`). Only then does it delete the rows (`lifecycle.rs:1412-1430`). Meanwhile the artifact rows still say `stored` with no `bytes_deleted_at`. If the sweep expires one of the thread's artifacts in that window, `recount_storage` computes `held_bytes > 0` from the remaining rows and writes a new non-zero row after the zero. The open span stops counting once the thread row is gone (`storage_cost` joins `threads`), so the cost is a few seconds of bytes. Separately, a failed `recount_storage` in the sweep is logged and not retried (`artifacts.rs:221-230`), so `threads.stored_bytes`, and the user's storage cost, stay too high until the thread's next storage change.

Fix: in the delete path, mark the artifact rows `bytes_deleted_at = now()` before `storage_cleared`. Have the sweep recount every thread with expired artifacts and no row newer than its last expiry, not only those expired in this pass.

### C14. The bridge's Origin check behind a provider proxy (low, suspected)

`viewer_allowed` accepts a viewer when there is no `Origin`, or when `Origin` matches `Host` or `X-Forwarded-Host`. The local proxy sets `X-Forwarded-Host`. I did not check what the Daytona preview proxy sends. If it forwards `Host` as the sandbox's internal name and sets no `X-Forwarded-Host`, every viewer on Daytona is refused, and the page shows a failed connection. Provider-check step 10 checks that the port is exposed and revoked, but does not open a WebSocket with an `Origin`.

Fix: add the WebSocket open with a browser-like `Origin` to provider-check step 10, and run it against Daytona.

### C15. Browser gaps (info)

These are not faults against the spec, but each makes the model act on a page it cannot see:
- A link with `target=_blank` or a `window.open` opens a tab the session never attaches to. The agent sees the old page, and no note says so.
- Downloads are neither allowed nor refused. Chromium's default applies, and the agent is not told.
- The accessibility outline covers the main frame only. Content in iframes (payment forms, embedded sign-in) is invisible, and its elements have no references.
- `browser.press` with `Shift+1` sends the digit, because `keys.rs` maps the DOM key without applying the shift to it.
- References are forgotten on navigations the tools start. A navigation the page starts itself is caught only when the node is missing (`stale_reference`), not when it has been reused.

### C16. Image and capabilities (info)

- `images/sandbox/Dockerfile` stops the build on any architecture other than amd64 ("no Chrome for Testing build for $arch"). This is clear and safe, but it means no arm64 image at all, not one without a browser. If arm64 is wanted, take Chromium from the distribution there, or skip the browser and leave `browser.*` to answer `browser_unavailable`.
- `Setup::find` checks for Xvfb, openbox, x11vnc, xdotool and xprop. It does not check for ffmpeg (screenshots and recordings) or Chromium. An image without them advertises `desktop`, then fails on the first screenshot with `internal`.
- `hello.capabilities` is `[desktop]` or empty (`core.rs:606-607`). The contract's example shows `terminals`, `desktop`, `record`. The control plane ignores the field.

## The `turn.started` question

The question: the daemon dies after `turn.started {input_seqs: [s]}` reached the control plane and before the input mark covered `s`. Is `s` lost, run twice, or refused?

What happens: `on_agent_start` stages `turn.started` and settles only the inputs whose user message Pi had already written (`seen`), then transmits. The input mark in `state.json` can therefore be below `s` when the event is acknowledged. On restart, `hello` carries a new `boot_id` and no `turn_id`. `welcome` closes the open turn with `DaemonRestarted`. That `turn.completed` has `boot_id` NULL, so under the `SETTLED` query `s` is still owed. The control plane sends `s` again, because it is above the daemon's mark, and then the recovery trigger. The new daemon gives `s` to Pi and emits `turn.started` naming `s`, which rule 4 accepts because `s` is owed.

So `s` is neither lost nor refused. It runs once, except when Pi had already written the user message into its session before the kill. Then the model sees it twice, which is the exception guarantee 12 allows. A restore on a new machine follows the same path. No test covers this window: `the_input_mark_survives_sigkill_of_the_daemon` was changed to wait for `state.json`, which avoids it.

## Contract and spec differences

Each can become a contract edit, or a code change where noted.

1. `daemon-protocol.md` hello example: the capabilities are `terminals`, `desktop`, `record`; the daemon sends only `desktop`, and the control plane ignores the field. Either drop `terminals` and `record` from the example, or send them.
2. `daemon-protocol.md` codes: `artifact.begin` and `artifact.commit` answer `thread_not_running`, and a second commit answers `invalid_request`. Neither is listed. `unavailable` is returned and is not a daemon code (C11, code change).
3. `daemon-protocol.md`, `desktop_unavailable`: also used for a desktop that failed to start, and for a provider without a live view. The meaning column should say so, or start failures should use another code (C12).
4. Socket codes for the agent's tools: `user_has_control`, `browser_unavailable`, `stale_reference`, `browser_error`, `recorder_unavailable` and `publish_failed` appear in no contract. They are the extension's interface and should be listed.
5. `data-model.md` `artifacts` row: the columns `pending`, `stored`, `duration_ms` and `bytes_deleted_at` are missing. `storage_key` and `url` are no longer written for stored artifacts.
6. `data-model.md` maintenance ("Delete artifacts past `expires_at`"): the code keeps the row and deletes only the bytes (`bytes_deleted_at`). Pending rows are deleted after 1 h with their object.
7. `data-model.md` idle clock: `last_used_at` also moves on `POST …/desktop/control`. Typing through VNC does not move it, so a user who holds control is paused at the idle time while working. Say which is intended.
8. `p5-control.md` item 5: "`thread.patch` carries the state the daemon reports". Live clients get the `desktop.state` event, and late ones get `caught_up.desktop`. No `thread.patch` carries the state. Change the spec to say the event does.
9. `artifact.created` has no `turn_id`, even for a recording made inside a turn.
10. `p5-tools.md`: "discarded when the turn is aborted". The code discards at every run end (C10).
11. `desktop.control` is accepted while the desktop is not running, and the holder then persists. The contract does not say what it means (C3).
12. Limits not in the contract: recordings capped at 256 MiB as well as 5 min, at 10 fps and at most 1280x800; screenshots scaled to at most 1280x800; `live_view_ttl` 15 min.
13. `desktop.env` sets only `DISPLAY` (spec p5-desktop item 5 says "and what a browser needs").
14. The control plane never sends `desktop.stop`. The desktop runs until a pause, a shutdown or a failure. If that is intended, say so in `p5-control.md`.
15. The holder returns to `agent` on every stop that finds a desktop running. That is not written anywhere.
16. Pause and repair kill the desktop and the browser (with `kill_now`). The capsule section of the daemon protocol does not mention it. It should say this happens before the answer once C1 is fixed.

## Untested promises

- That the desktop and the browser are gone before the pause capsule's answer (C1). The test waits for the event only.
- Local-provider destroy or pause with a desktop, browser or recorder running (C2).
- The holder after a live view expires, and after `desktop.control user` on a stopped desktop (C3).
- The recording size cap (`-fs`). Only the duration cap is tested.
- That the MP4 plays after a stop through `SIGINT`, or after an ffmpeg failure (C4).
- A publish whose commit answer is lost, or that spans a reconnect (C5).
- The `turn.started` kill window (see above).
- A stop or pause during a display-server restart (C6).
- Live views after a control-plane restart, and after a desktop failure between start and remember (C7).
- The Daytona proxy and the bridge's Origin check (C14).
- Popups, downloads and iframes in the browser (C15).
- The storage meter during a thread's deletion and after a failed recount (C13).
- The tools unit tests pass without running anything when Chromium is not on `PATH` and `NANODE_CHROMIUM_BIN` is unset. CI that lacks Chromium reports green without testing the browser or the recorder.
- The desktop integration tests run the bridge as the agent user from the build directory. They fail when that user cannot reach it, so they depend on the target directory's permissions (see "Tests run").

## Checked and sound

### Artifacts (control plane)
- `artifact.begin` is idempotent per key. The stored result holds only `{artifact_id}`, and a resend re-signs a fresh `put_url` (`with_put_url`). Once committed, a resend no longer signs an upload. Tested.
- The per-thread cap counts pending and committed bytes and excludes expired bytes, under the thread's row lock, so two concurrent begins cannot both pass the cap.
- `commit_artifact` locks the owner, then the thread, then the artifact row, in the same order as the capsule commit. It refuses an unknown, foreign or already-committed artifact, and appends `artifact.created` once.
- The storage HEAD happens outside the transaction. A mis-sized object is deleted, and the artifact stays pending for a correct upload. Tested.
- The sweep uses `SKIP LOCKED`, notes keys in `capsule_orphans` before deleting, and deletes expired bytes once. Abandoned uploads are dropped after `pending_ttl`. Tested.
- The download URL needs the owner, a stored committed artifact and a thread not being deleted, and its TTL is capped at the artifact's expiry. Tested.
- Thread delete removes every object under the thread's prefix and checks that the list is empty before deleting rows. Tested.
- Storage rows are dated with the database clock (rule 9).

### Live view and control
- `live_view` requires `active`, checks the provider's kind, waits for `desktop.start`, exposes the web port, remembers, then checks again, and revokes when the thread moved. Leaving `active` revokes through `Core::publish`. A desktop stop (status or event) revokes. Tested for pause and delete.
- Live-view and control requests do not keep a thread awake beyond the idle clock. No daemon report moves `last_used_at` (rule 4).

### Local provider proxy
- One listener per exposure on loopback. The token is checked as the first path segment, and cookies and auth headers are stripped. Revoke and expiry cut open WebSocket connections through the watch channel. Pause, destroy and force-stop revoke the machine's exposures.

### Daemon desktop
- One start at a time under the ops lock. A leftover desktop group is ended at daemon start, and the env file is emptied.
- x11vnc's view-only mode follows the holder, with a kill as a last resort when `-remote` fails three times. The holder is re-applied after an x11vnc restart.
- Restarts are bounded (5 in 60 s), after which the desktop gives up and reports.
- The daemon's own input is refused while the user holds control. Coordinates from a scaled screenshot map back to the display (`screen::to_display`). Tested with a real display.

### Recorder
- One recording at a time. The duration cap publishes once, a discard leaves no file and no process, and the output is H.264 MP4 with the index at the front. Tested, and passed here with Chromium and ffmpeg.
- The upload goes through the capsule uploader with its retries. The size is signed into the PUT URL.

### Daemon join
- Tool request keys are unique per boot (`tool-<boot>-<n>`), so a resend after a reconnect is answered from the stored result.
- Shutdown order: Pi, then the tools (20 s), then the desktop, so no tool call restarts the desktop after its stop.
- The `turn.started` recovery path (see above).

### Migration (`20261206000000_artifact_bytes.sql`)
- New columns use constant defaults (`not null default false`) or are nullable, so there is no table rewrite. Existing rows become `pending = false, stored = false`, which the code reads as links, as they were.
- The partial indexes `artifacts_expiring` and `artifacts_pending` match the sweep's `WHERE` clauses.
- Minor: no CHECK enforces `pending ⇒ stored` or that a stored row has `bytes`. The indexes are not built `CONCURRENTLY`, which is fine for a small table at this stage.

## Tests run

- `cargo test -p nanode-daemon --bin nanoded tools::` with `NANODE_CHROMIUM_BIN` set to the Chromium in `/opt/pw-browsers/`: 5 passed.
- `cargo test -p nanode-daemon --test desktop`: 4 failed here for an environment reason. The agent user could not run `nanoded desktop-bridge` from my build directory (its parent is mode 700). This says nothing about the code, but see "Untested promises".
- `cargo test -p nanode-control --test screen` against the dev Postgres: 9 passed.

## Not reviewed

- Live view on Daytona (no provider access): C14 stays suspected.
- Real model runs through Pi with the screen tools.
- The end-to-end test (`p5-e2e.md`) was read only, not run.
- Security aspects (VNC password handling, the bridge's exposure, page text as data) belong to the security review.
