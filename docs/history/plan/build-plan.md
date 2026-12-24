<!-- Snapshot of the owner's Nanode build plan, taken 2026-12-03. The live document is the source of truth. -->
# Nanode build plan
2026-12-01 · @ben
## What Nanode is
Nanode is a mobile-first cloud coding agent. Each thread in the iOS app is an agent working in its own cloud VM with a desktop, which the user can watch, steer, and get video proof from.
The flow is: user, iOS app, Nanode control plane, sandbox VM running the agent.
Nanode is an open-source hobby project with one user, its owner, built to show the whole system working end to end. Engineering quality is not traded away for that: it is designed to be fast and to scale to many users, while billing and App Store release stay out of scope.
Every decision in this plan is judged against these principles, in order:
1. Idle costs almost nothing. A thread untouched for months holds stored state only, never running compute.
2. Fast where the user feels it. Time to first token, time to open a thread, and time to wake a sleeping thread.
3. Threads are parallel and isolated. One sandbox per thread, many running at once, nothing shared between them.
4. State is portable. Any thread can be restored into a brand-new VM, including on a different provider.
5. Parts are swappable. The sandbox provider, the agent harness and the model each sit behind an interface Nanode owns.
6. Few languages. Rust on the server hot path and inside the VM, Swift on the phone, TypeScript only for harness extensions.
## How agents use this plan
This plan is written for a team of AI agents. It sets defaults and reasons, not a script, and agents may change a default when it fails in practice.
| Role | Model | Owns |
| Orchestrator | Claude Fable 5.2 (claude-fable-5-2), high effort | Spawning and briefing subagents, architecture, interface contracts, task specs, integration, final review and merge, the decisions log, this document |
| Subagents | Claude Opus 5.5 (claude-opus-5-5), high effort | One narrow task each: a component, a test suite, or a review |
Build first. The goal is a working product, end to end: the app, the backend and the sandbox. Do not benchmark, optimise, harden or compare tools unless something is visibly broken or slow in use. When a task starts to look like a side quest, take the simplest option that works and move on.
Rules of engagement:
- Defaults can be overturned. Every stack choice below names alternatives. Change one only when it blocks progress or clearly fails a principle. Do not run comparisons for their own sake. The orchestrator decides and records it in docs/decisions/ with the reason and the date.
- Read current docs first. Versions, limits and prices here are as of 1 December 2026 and will drift. Before using any SDK or platform feature, search the web and read its current documentation.
- Spec before code. Every task starts as a short markdown spec: what the change does, how we will know it works, and what it must not break.
- Builders do not review their own work. Anything on the hot path or a security boundary gets a second agent as reviewer.
- Fixed points. Do not change these without asking the owner: the six principles, the product flow, and the rule that model keys never enter a sandbox.
- Ask the owner before starting a paid plan or raising a vendor spend cap, deleting stored data, or making anything public, including the repository.
### Build environment and budget
- Where it runs. The orchestrator and subagents work on the owner's MacBook, which has Xcode and the iPhone simulator. The iOS app is built and tested there in the simulator.
- One machine. Subagents share its CPU, memory and disk. Give each its own git worktree, and limit how many compile or run a simulator at once.
- No token cap. The owner has set no limit on model spend for the build. The orchestrator reports tokens used per phase so the spend stays visible.
### The owner's role
The owner reviews and makes design decisions when they choose, not on a schedule. Agents do not wait: they proceed on the defaults here and mark each choice in docs/decisions/ as provisional. Each phase ends with a short report, the exit-test result and a demo recording, so the work is easy to check. An owner decision always overrides a provisional one.
## Architecture at a glance
Nanode has four parts: the iOS app, one control-plane service, one sandbox per thread, and a stored capsule per thread.
<embed {'id': '.24144', 'h': '45853051', 'caption': 'Nanode architecture · phone, control plane, sandbox, capsule', 'ref': 'node/f1d153c9-473d'}>
The phone talks only to the control plane, the sandbox dials out to it, and the capsule is what lets a thread move to a new VM.
How one message travels:
1. The app sends the message over its WebSocket. The control plane checks the Supabase session and stores the message.
2. If the thread is asleep, the lifecycle manager wakes it: resume the paused VM, or create a VM and restore the capsule.
3. The daemon, which holds an outbound connection to the control plane, hands the message to the harness.
4. The harness calls models through the proxy and runs tools in the workspace.
5. Each step becomes a numbered event. The daemon sends it up; the control plane appends it to Postgres and fans it out to connected phones.
6. If the phone is offline, events wait in the log. A push notification goes out when the turn ends or the agent needs input.
7. When the turn ends, the daemon writes the capsule and the idle timer starts.
## Stack decisions
The default stack is three languages: Rust for the control plane and the in-VM daemon, Swift for the app, and TypeScript only for harness extensions. Supabase replaces a hand-built product API.
| Layer | Default | Why | Alternatives to test |
| iOS app | Swift and SwiftUI | Native terminal rendering, video, push and background behaviour | React Native, if Android or a shared web client becomes a goal |
| Auth | Supabase Auth with native Sign in with Apple | Already available; the native flow needs no secret rotation | Passkeys later |
| Database | Supabase Postgres | Threads, messages, usage, lifecycle state; row-level security per user | None planned |
| Object storage | Supabase Storage over its S3 protocol | 100 GB included on Pro, then $0.0213 per GB-month | Cloudflare R2 ($0.015 per GB-month, free egress) if video egress grows |
| Control plane | One Rust service on tokio and axum | One small binary serves the API, the WebSocket gateway, sandbox orchestration, the model proxy and webhooks | Split the gateway out only when it must scale alone |
| Control plane hosting | Railway | Usage-based billing; its docs exempt WebSockets from duration limits; can sleep with no traffic | Render at a fixed $7 per month, also with no WebSocket limit |
| Scheduled jobs | Supabase Cron calling a control-plane endpoint | Lets the idle reaper run even when the control plane is asleep | An in-process timer if the service is always on |
| Live event stream | Nanode's own WebSocket | Supabase Realtime bills every recipient message and replays at most 25, which does not fit token streaming | Realtime Broadcast for low-volume thread status only |
| Lifecycle state | A Postgres state machine in the control plane | No extra infrastructure; transitions are idempotent rows | DBOS (Postgres-backed, Rust SDK) if workflows grow; Temporal is more than v1 needs |
| Sandbox | Daytona Linux VM sandboxes | Pay as you go, pause with memory, built-in desktop and recording, no session cap | E2B, Modal, Railway Sandboxes; tried only if Daytona fails the phase 0 check |
| In-VM daemon | A Rust static binary | Dials out to the control plane, so no inbound ports; owns terminals, files, the harness process and the capsule | None planned |
| Agent harness | Pi, version pinned, in RPC mode | MIT licence, any model provider, built to be driven by another program | Codex app-server, OpenCode |
| Harness extensions | TypeScript | Pi's extension language | None |
| Model access | A proxy inside the control plane | Keys stay out of the VM; per-thread metering, budgets and prompt caching | A hosted gateway, if one is cheaper to run |
| Push | APNs sent from the control plane | One fewer vendor | A push service if Android arrives |
The sandbox default is a judgment call, not a measured result. Because thread state is portable (see the capsule below), switching provider later is a contained change.
## Threads, sleep and portable memory
A thread is a row in Postgres plus at most one sandbox, and only an active thread pays for compute. Each thread moves between three states.
| State | What exists | Wake target | What it costs |
| Active | A running VM with the agent and desktop | Already awake | Compute, per second |
| Warm | A paused VM with memory and processes saved by the provider | About a second | Disk only |
| Cold | No VM at all; a capsule in object storage | Tens of seconds | Storage only, well under a cent per month |
The wake targets are rough goals, not requirements.
### Transitions
- Active to warm after about 10 minutes with no user input and no agent work in progress.
- Warm to cold after about 3 days. The sandbox is destroyed once the capsule is confirmed written.
- Any state to active on a user message, a webhook such as a CI result, or a schedule. Input that arrives while a thread wakes is queued and delivered in order.
Both timers are per-user settings with defaults, and tuning them is part of the cost work.
### The capsule
The capsule is the portable memory: a small, provider-independent bundle per thread that can rebuild the thread in a brand-new VM. It holds:
1. Conversation. The harness session log and its latest compaction summary.
2. Workspace. For each repository: the remote, the base commit, the work branch pushed or bundled, uncommitted changes as a patch, and untracked files under a size cap.
3. Environment recipe. The base image, the setup script, and the tools the agent installed, so the environment is rebuilt instead of copied.
4. Agent notes. A notes file the agent keeps current: what it was doing, what it decided, what comes next.
5. Manifest. Schema version, checksums, sizes, and the event sequence number at capture.
It leaves out dependency caches, build output, browser profiles and every secret.
Rules for the capsule:
- Write it at the end of every agent turn and before every pause, so a crash never loses more than one turn.
- It is the source of truth. Nothing else is needed to bring a cold thread back.
- A restore test: destroy the VM, restore the capsule into a fresh VM, and check that the agent can say what it was doing and that the project's tests still run.
### Many threads at once
Each thread owns its sandbox and capsule, so threads never share state. The control plane enforces a per-user cap on active sandboxes and queues work beyond it. Provider limits apply too: E2B allows 10 concurrent sandboxes on Hobby and 100 on Pro, and Railway allows 50 per environment on Hobby and 100 on Pro.
## Cost model and controls
Compute is paid per second and only while a thread is active; a sleeping thread costs disk or storage only.
### What a sandbox costs
List prices for a 2 vCPU, 4 GiB sandbox, read on 1 December 2026:
| Provider | Per active hour | Plan fee | Idle behaviour |
| Daytona | $0.166 | None; $200 of free compute | Stopped or paused bills disk only, $0.000108 per GiB-hour after 5 GiB free |
| E2B | $0.166 | Hobby is free with 1-hour sessions; Pro is $150 per month | Paused sandboxes are kept until killed; no paused-storage charge is listed |
| Modal | $0.238 | Starter is free with $30 of monthly credits | No pause; filesystem snapshots expire after 30 days unless set otherwise |
| Railway Sandboxes | $0.09 to $0.42 | Draws from the plan's included usage | Destroyed when idle; disk checkpoints persist |
Railway bills CPU actually used and memory in use, so its figure is a range: the low end is 30% of one vCPU with 1 GB, the high end is 2 vCPU fully busy with 4 GB.
### What one thread costs
At the Daytona list price for 2 vCPU and 4 GiB:
- Always on for a month: about $121.
- Used one hour a week, asleep otherwise: about $0.72 of compute.
- Warm with a 10 GiB disk: about $0.39 a month.
- Cold with a 50 MB capsule: about a tenth of a cent a month.
Fixed platform costs are small by comparison: Supabase Pro from $25 a month, and the control plane on Railway Hobby at $5 or Render at $7. Model tokens are expected to be the largest variable cost, so they are metered per thread from day one.
### Rules that keep it low
1. Nothing outlives its idle timer. A reaper pauses and archives on schedule, and a nightly sweep compares the provider's running sandboxes with Postgres and kills orphans.
2. Start small. Use the smallest size that works, and start the desktop only when a task needs a screen.
3. Pause during waits. A thread waiting on CI or on the user is paused, not left idling.
4. Control model spend in the proxy. Prompt caching, context compaction, and per-thread and per-user budgets.
5. Stream and record on demand. Live view runs only while someone is watching. Videos are short, compressed, and expire after 30 days by default.
6. Cap concurrency. Each user has a limit on active threads; extra work queues.
7. Meter everything. Sandbox seconds, tokens and stored bytes are written per thread to a usage table and shown in the app.
8. Set vendor spend caps and alerts on every cloud account before agents run unattended.
## Agent runtime inside the VM
The agent works through the cheapest channel that does the job, and screenshots are the last resort.
### What runs in each VM
- Base image. Ubuntu with common toolchains, Chromium, the Nanode daemon, the pinned harness and its extensions. It is built once and stored as a provider snapshot so new VMs start from it.
- Nanode daemon. On boot it dials the control plane with a one-time token. It runs the harness, owns terminal sessions, serves file reads and diffs, forwards preview ports, controls the desktop, records video, and writes and restores the capsule.
- Harness. Pi runs as a child process in RPC mode, with its model endpoint pointed at the Nanode proxy. The daemon translates Pi's events into Nanode's own event schema, so the app never depends on Pi's protocol.
### Tool channels
| Channel | Used for | How |
| Shell and files (default) | Code, git, builds, tests | The harness's built-in tools, run in daemon-owned terminals the user can also see and type into |
| Browser | Web apps under test | Chrome DevTools Protocol against a visible Chromium, acting on elements by reference |
| Accessibility tree | Native desktop apps | The Linux accessibility API: roles, names and states as text |
| Pixels (fallback) | Canvas or unlabeled UI | Screenshot plus mouse and keyboard input |
The browser and pixel channels are harness extensions; the accessibility tree is added only if a task needs it. A skill tells the agent to use the lowest channel that works.
### Screen, live view and video
- Screen. An X11 virtual display with a light window manager, started on demand.
- Live view, first version. The provider's built-in VNC stream; Daytona and E2B both ship one. The user can take control and hand it back.
- Live view, later. Not planned. WebRTC from the daemon only if the VNC stream proves unusable.
- Video. A record_screen tool encodes H.264 MP4 with ffmpeg, uploads it, and emits an artifact event that triggers a push. Daytona's built-in recorder uses MPEG-4 Part 2, which some players will not show inline, so Nanode encodes its own.
### Long runs
- The harness session is persisted after every step and included in the capsule. Pi 1.0 shipped with Pi Durable for resuming interrupted runs; read its current docs before relying on it.
- Pi has no built-in sub-agents. In Nanode, parallel work is a product feature: one thread per task, and later a thread that can start child threads.
## iOS app
The app is a native SwiftUI client that renders an event stream; it holds no agent logic.
### Screens
- Threads. Every thread with its state (active, warm, cold), last activity and cost so far. Start a new thread by picking a repository and writing a task.
- Thread. The conversation, agent steps, diffs, and artifacts such as videos and screenshots. Messages can steer a running agent or queue as follow-ups.
- Terminal. A real terminal attached to the same session the agent uses.
- Desktop. Live view of the VM's screen, with take control and hand back.
- Settings. Connected accounts, budgets, idle timers and notification choices.
### Realtime behaviour
- One WebSocket carries everything. On connect the server sends a baseline for each open thread, then small patches.
- Every event has a sequence number. The app stores the last one it applied and sends it on reconnect, so it resumes without gaps or duplicates.
- Streamed text is batched on the server, about every 50 ms, so rendering stays smooth.
- Terminal bytes travel as binary frames on a separate channel and are never batched with the event log.
- When the app is in the background the socket closes. A push notification arrives when a turn ends, the agent needs input, or a video is ready.
- Threads and recent events are cached on the device so the app opens instantly and works for reading while offline.
### Performance
The app should feel instant in normal use: it opens from cache, streams text smoothly, and shows progress while a thread wakes. There are no device benchmarks and no performance gates. If something feels slow in use, fix that thing.
## Security
The sandbox runs untrusted code, so it is treated as hostile: it holds no long-lived secrets and can reach Nanode only through the daemon's outbound connection.
- Model keys never enter a sandbox. The harness calls the Nanode proxy with a short-lived token scoped to one thread. The proxy adds the real key.
- VM isolation. Use sandboxes with their own kernel. Daytona's default class is a shared-kernel container, so the VM class must be chosen explicitly.
- No inbound ports. The daemon dials out. Preview URLs go through an authenticated proxy.
- Short-lived git credentials. Mint repository-scoped tokens per session, for example from a GitHub App. No personal access tokens in the VM.
- User secrets. Stored encrypted in Supabase, injected at wake, and never written to the capsule or the event log.
- Row-level security. Every table and storage path is scoped to its owner. Video links are signed and short-lived.
- Untrusted content. Text from repositories, web pages and tool output is data, not instructions. Pushing to a default branch, deploying, or spending money needs approval in the app.
- Network policy. Block cloud metadata addresses by default.
- Audit trail. Every tool call and approval is in the event log.
- On the phone. Session tokens live in the Keychain.
Because the repository is public, no secret is ever committed. Configuration comes from the environment with an example file, and CI scans every commit for keys.
## Build phases
The build runs in eight phases, each with an exit test that must pass before the next begins. No dates are set; the orchestrator proposes a schedule after phase 0.
| Phase | What gets built | Done when | Delegated to Opus 5.5 subagents |
| 0. Contracts and provider check | The event schema, daemon protocol, sandbox-provider interface and capsule schema. A quick check that Daytona's VM class can create, pause, resume and run a desktop | The contracts are written and reviewed; the check passes, or E2B is tried next | The provider check; one reviewer per contract |
| 1. Walking skeleton | Control plane, daemon and harness on one provider, driven by a command-line client | A scripted prompt edits a repository and opens a pull request, with events streamed end to end | Daemon, provider adapter, model proxy |
| 2. iOS core | Sign-in, thread list, thread view, reconnect and resume, push | Cutting the network mid-stream leaves no gaps or duplicates after reconnect | App screens, event store, push |
| 3. Sleep and capsule | Lifecycle state machine, reaper, capsule write and restore, wake on message | A cold thread restores into a fresh VM and carries on; an idle account shows zero running sandboxes | Capsule writer, restorer, reaper |
| 4. Many threads | Concurrency caps, queueing, usage metering, budgets | Ten threads run in parallel on one account with no cross-talk; usage shows per thread | Metering, queueing |
| 5. Screen | Desktop on demand, browser and pixel tools, live view, video artifacts | The agent changes a web UI and sends a video proving it; the user takes control from the phone | One subagent per tool channel; recorder; live view |
| 6. Terminal and connectors | Interactive terminal, GitHub App, webhooks, skills | A failing CI run wakes a cold thread, which pushes a fix | Terminal view, GitHub integration, webhook handlers |
| 7. Finish | Fixes from real use, a pass over the security list, README, architecture notes, one-command setup, demo video | A newcomer can run Nanode from the README with their own keys | Docs, setup script, security review |
Phases 2 and 3 can run in parallel once phase 1 passes, because both build against the contracts from phase 0. The orchestrator (Fable 5.2) owns the contracts, integrates every phase, and runs each exit test itself.
## Working method
Nanode is a new build, not a rewrite, so what transfers from this year's AI-led rewrites is the method. Anthropic and GitHub both report that writing the code became cheap and proving it correct became the work.
| Lesson | Where it comes from | How Nanode applies it |
| Write the spec first: what it does, how we know it works, what it must not break | Microsoft, Copilot Cowork | No task starts without a short spec in the repository |
| Builders do not review their own work | Bun's Rust rewrite | A second agent reviews anything on the hot path or a security boundary |
| Fix the process that produced the code, not the code | Anthropic's migration guide | When output is wrong, the orchestrator corrects the spec and reruns the task |
| Passing tests is not proof: Anthropic's port passed about 98% of tests while matching about a quarter of live traffic | Anthropic, Messages API | Each phase is done only when the real system passes its end-to-end test |
| Keep the per-token path in one language: a partial rewrite saved only 8 to 10% of CPU | Anthropic, Messages API | Rust from the daemon to the socket, with no second language in between |
| State the end goal completely; vague goals get partial work | GitHub, Copilot runtime | Specs name the end state and what is out of scope |
| Parallel agents collide in shared git state | Bun's Rust rewrite | One worktree per subagent; no stash or reset; commits name specific files |
| Unwritten behaviour gets lost: Microsoft's port broke event ordering nobody had specified | Microsoft, Copilot Cowork | Ordering and delivery guarantees are written into the event contract |
These write-ups also support starting in Rust instead of porting later. GitHub measured 7.55 to 120 session lifecycles per second after its port, Anthropic about 70% less CPU per request, and Microsoft a median time to first token of 2.7 seconds against 7.9.
## Open questions
None of these needs a study. Each is settled by building the simplest version and changing course only if it fails.
- Sandbox provider. Start on Daytona's VM class. If it cannot pause, resume or run a desktop reliably, try E2B.
- Harness. Start on Pi. Swap only if it blocks something Nanode needs.
- Live view. Use the provider's VNC stream.
- Long WebSockets on Railway. Railway's docs say there is no duration limit; one third-party guide reports a 15-minute cap. The app resumes after any drop, so this matters only if drops are frequent. Render is the fallback.
- Lifecycle engine. A Postgres state machine. Revisit only if threads get stuck.
- Capsule size. Set the untracked-file cap from the first real repository restored in phase 3.
### Decisions for the owner
Decided by the owner:
- Scope. Build the product end to end. No benchmarking, device tuning or hardening side quests.
- Audience. The owner only. Billing, pricing and App Store release are out of scope; per-user data scoping stays in so the design can grow.
- Model tokens. The owner's own API keys, set through environment configuration. Anyone else running the open-source code brings their own.
- Build budget. No token cap.
- Cloud spend. Caps stay on the sandbox and Supabase accounts; the owner sets the amounts.
- Apple Developer Program. The owner has a paid membership, so Sign in with Apple and push notifications are in.
- Review. The owner checks work and makes design decisions when they choose.
Still open, with the default agents use until the owner says otherwise:
- Open-source licence. Default: MIT, the same as Pi.
- Which model the in-app agent uses. Default: configurable, with a sensible default picked by the orchestrator.
- Idle timers. Default: 10 minutes to warm, 3 days to cold.
- Android or a web client. Default: out of scope.
## Sources
Prices, limits and versions were read on 1 December 2026 and will change.
How others built it
- What We Learned Building Cloud Agents (Cognition)
- Blockdiff: VM disk snapshots (Cognition)
- Cursor agents can now control their own computers
- How we set up our cloud agent environment (Cursor)
- Hybrid Computer Use (arXiv)
AI-led rewrites and performance work
- Migrating our Messages API to Rust (Anthropic)
- How we made claude.ai 3x faster in two weeks
- How Anthropic runs large-scale code migrations with Claude Code
- Rewriting Bun in Rust
- Migrating the GitHub Copilot runtime to Rust (GitHub)
- Lessons from building Copilot Cowork (Microsoft)
Sandboxes
- Daytona: pricing, billing by state, persistence, sandbox classes, computer use and recording
- E2B: pricing, persistence, auto-resume, desktop template
- Modal: pricing, snapshots
- Railway: Sandboxes
Platform
- Supabase: Realtime pricing, Realtime limits, Broadcast and replay, Storage pricing, S3 compatibility, Sign in with Apple, Cron
- Railway: network specs and limits
- Render: pricing
- Cloudflare R2 pricing
- DBOS
Harness
- Pi: overview, RPC mode, SDK, changelog
- Codex App Server (OpenAI)
- OpenCode SDK
