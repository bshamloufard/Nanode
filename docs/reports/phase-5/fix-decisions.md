# Phase 5: what was decided for each review finding

The orchestrator's decisions on the [security](review-security.md) and
[correctness](review-correctness.md) reviews. "Fix" means fixed in this
phase by an agent that did not write the code, with a test that fails
without the fix. Four fixers: **desktop** (the daemon's desktop, bridge
and the join in `core.rs`), **tools** (browser, pixels, recorder),
**control** (the control plane and the local provider) and **firewall**.

## Security

| # | Decision | Who |
|---|---|---|
| S1 bridge beaten by DNS rebinding | Fix. The bridge serves only under a random path made per start (`desktop.start` answers it as `web_path`), and refuses every other path. The control plane builds the client's URL with the path. The `Origin` rule goes (see C14). | desktop, control |
| S2 upload URLs that outlive a pending artifact | Fix. An upload URL never outlives its row's pending window; a repeat of `artifact.begin` too close to the end is refused. Deleting a thread destroys its machine before its objects. | control |
| S3 no limit on live views | Fix. Two live views per thread (a third revokes the oldest) and six requests a minute per user (`rate_limited`). | control |
| S4 taking control is not a boundary against the agent | **Not changed; stated.** The desktop is the agent's own: it starts programs there from its shell, so it can always see and drive it. Taking control lets the user steer the agent's desktop; it does not hide anything from the agent, and it does not stop the agent (abort does). The client protocol, the report and the iOS handoff say so, and the handoff asks for that warning on the take-control screen. Running the display as a second user is recorded as an option for the owner. | orchestrator |
| S5 the daemon publishes whatever the recording file holds | Fix. Before `artifact.begin` the daemon checks the file is an MP4 with its index (`ftyp`, then `moov`, sizes consistent); `record.start` is refused when no turn is open; a recording that ends by its cap after the run ended is discarded. | tools |
| S6 content type not bound | Fix. Media types allowed per kind (video: `video/mp4`; screenshot: `image/png`, `image/jpeg`; file and diff: `text/plain`, `application/octet-stream`, `application/zip`, `application/pdf`, `image/png`, `image/jpeg`, `video/mp4`), the type signed into the upload and sent by the daemon, and downloads signed with the row's type and `attachment`. | control, tools |
| S7 live-view revocation gaps | Fix the two that can be: check the desktop still runs after the handle is remembered; refuse a web port below 1024 or one the provider reserves. A control-plane restart leaves URLs to their 15 minutes: a known gap. | control, desktop |
| S8 unbounded memory in the daemon | Fix. Ten dialog notes and a count; two screenshots at a time. | tools |
| S9 the VNC password is readable by the agent | Spec corrected. | orchestrator |
| S10 no sandbox fallback; the metadata rule that does not exist | Fix the rule: the plan says cloud metadata addresses are blocked by default, the provider contract says the daemon does it where the provider does not, and nothing did. The daemon adds firewall rules at start when the image asks for them, and refuses to start the agent if it cannot. `--no-sandbox` stays (a known gap; real-account check). | firewall |
| S11 documents now wrong | Corrected. | orchestrator |

## Correctness

| # | Decision | Who |
|---|---|---|
| C1 the pause kill races the capsule answer | Fix. This was the orchestrator's join. Tools stopped and desktop killed, and waited for, before the capsule is written; no start slips in until the machine is paused. | desktop |
| C2 screen processes escape the local provider's pause and destroy | Fix on both sides. The local provider signals every process of the machine's session, not only its group; the daemon records the browser's and recorder's groups and ends leftovers at start, as it does the desktop's. | control (provider), desktop, tools |
| C3 control never returns to the agent | Fix. Control goes back to the agent when the thread's last live view expires or is revoked and when the desktop stops for any reason; `desktop.control user` is refused while no desktop runs (`desktop_unavailable`); the tools check the holder before starting a desktop. | control, desktop, tools |
| C4 a failed ffmpeg exit is published | Fix (with S5's check). | tools |
| C5 artifact requests expire after 60 s | Fix. A publish has one deadline, survives a reconnect, and an unknown outcome is reported as unknown. | tools |
| C6 a stop during a display restart is late | Fix. | desktop |
| C7 live-view exposures left unrevoked | Fix: expose and remember in a task the request's timeout cannot cancel; the hub's desktop state is cleared when the daemon disconnects. Restart: known gap (S7). | control |
| C8 `desktop.state` can say running after the desktop died | Fix. | desktop |
| C9 recording files left by a killed daemon | Fix. | tools |
| C10 what the agent hears about a recording | Fix: the next tool result of the run says a recording reached its cap. The spec is changed to what the code does: a recording not stopped is discarded when the run ends, however it ends. | tools, orchestrator |
| C11 codes the daemon does not know | Fix (`internal`); the contract lists the two others. | control, orchestrator |
| C12 restarts on fixed ports; every failed start is `desktop_unavailable` | Fix: a restart picks a free port and display again; a start that failed answers `internal`. | desktop |
| C13 the storage meter around a deletion | Fix. | control |
| C14 the bridge's `Origin` check behind Daytona's proxy | The `Origin` rule is removed. With S1's path the URL is the credential, as it is on the provider's proxy, and a page that does not have the URL cannot reach the bridge whatever its origin; a rule that depends on which headers a vendor's proxy forwards could lock every viewer out. Step 10 of the provider check opens a WebSocket through the exposed URL, so a real account shows whether the path survives the vendor's proxy. | desktop, control |
| C15 browser gaps | Two fixed (a new tab or popup is reported in the tool's answer and closed; `Shift` with a digit types the shifted character). Iframes and downloads: known gaps. | tools |
| C16 image and capabilities | `Setup::find` also looks for ffmpeg; the daemon says `record` when the recorder can run. arm64: known gap. | desktop |

## The `turn.started` window

The correctness review traced what happens when a daemon dies after
`turn.started` reached the control plane and before its input was marked:
the input is sent again and runs once, or is seen twice by the model when
the harness had already written it, which the event contract's guarantee
12 allows. No change. It is listed under untested promises in the report.
