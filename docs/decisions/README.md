# Decisions

One file per decision: what was decided, why, and when. Every decision made
by the agents is **provisional** until the owner confirms it; an owner
decision always overrides. Newest last.

| # | Decision | Status |
|---|---|---|
| [0001](0001-backend-only-in-the-cloud.md) | Build the backend only, in a cloud container; the CLI stands in for the phone | Owner |
| [0002](0002-durable-events-and-ephemeral-deltas.md) | Durable numbered events plus unstored text deltas with offsets | Provisional |
| [0003](0003-control-plane-api-beside-supabase.md) | The control plane has a small API of its own; Supabase is auth, database and storage | Provisional |
| [0004](0004-model-calls-through-a-local-forwarder.md) | The harness calls a forwarder in the daemon; three token kinds | Provisional |
| [0005](0005-content-addressed-capsule.md) | Capsule parts are content-addressed blobs | Provisional |
| [0006](0006-fakes-and-the-local-provider.md) | Tests run against fakes and a local process provider until keys arrive | Provisional |
| [0007](0007-default-model.md) | The in-app agent defaults to `claude-opus-5-5`, configurable | Provisional |
| [0008](0008-licence.md) | MIT licence | Provisional |
| [0009](0009-lifecycle-engine.md) | Lifecycle is compare-and-swap rows in Postgres, driven by cron and an in-process tick | Provisional |
| [0010](0010-pi-pin-and-model-compat.md) | Pi pinned at 1.7.0; one thinking-parameter compatibility step in the proxy | Provisional |
| [0011](0011-daytona-v0-and-desktop.md) | Target Daytona v0; the daemon runs the desktop, the provider signs the URL | Provisional |
| [0012](0012-hosting-notes.md) | Hosting facts that shape the control plane | Provisional |
| [0013](0013-contract-review-outcomes.md) | Outcomes of the contract reviews | Provisional |
| [0014](0014-contract-holes.md) | Eight holes found while revising the contracts | Provisional |
| [0015](0015-two-users-in-the-sandbox.md) | Two users in the sandbox: the adapter's (may sudo) and the agent's (may not) | Provisional; owner to choose whether the agent gets root |
| [0016](0016-sleep-and-capsule-rules.md) | Sleep and capsule rules: a machine holding the only copy of work is never destroyed | Provisional |
| [0017](0017-many-threads-rules.md) | Many threads: nothing a sandbox does can cost more than the limits say | Provisional |
| [0018](0018-screen-rules.md) | The screen: the desktop is the agent's own; only a URL the owner asked for reaches it | Provisional; owner may choose a second user for the display |
| [0019](0019-connectors-rules.md) | Connectors: every use of GitHub is tied to a person GitHub vouched for; what arrives from outside is data | Provisional |
| [0020](0020-who-may-use-it-and-what-is-enforced.md) | Who may use the service (an allowlist), and which promises are enforced rather than asked of the model | Provisional |
| [0021](0021-daytona-container-sandboxes.md) | Daytona container sandboxes are allowed by a setting; what is given up against a VM | Decided by the owner; details provisional |
| [0022](0022-ios-app-architecture.md) | The iOS app: a Swift package (wire types, the log, the engine) under SwiftUI screens that take values; how the design meets the backend | Provisional |
| [0023](0023-ios-colour-language.md) | The iOS app's colour: grey is the material, hue is a signal on a mark, nothing glows ([`ios/colour.md`](../ios/colour.md)) | Provisional |
| [0024](0024-ios-machine-deck.md) | The iOS machine panel: one screen frame that never moves, seen through a camera; the app owns every touch and sends the machine a pointer, buttons and keys ([spec](../history/specs/ios-machine-deck.md)) | Provisional; run against a real machine on the local stack, not on a phone |
| [0025](0025-changing-a-threads-model.md) | A thread's model and effort can change; the change waits for the thread to be idle, so the proxy still allows one model at a time | Provisional |
| [0026](0026-background-work.md) | Background work: a task is a process the daemon owns, a subagent lives inside one tool call, a background session is a thread with a parent; small caps, depth 1 | Provisional |
| [0027](0027-ios-status-mark.md) | The iOS status mark: the approved shaded blocks, drawn with Metal and a depth buffer, one display link for every moving mark, still frames drawn once and shared; in the status pill only | Replaced by 0037 |
| [0028](0028-ios-code-reader.md) | The iOS code reader: one text view for files, diffs and artifacts; lines wrap or scroll sideways; code coloured on the phone as content ([`ios/colour.md`](../ios/colour.md), section 10) | Provisional |
| [0029](0029-ios-motion-at-120hz.md) | The iOS app's motion at 120 Hz: per-frame values read only by what moves, shadows from outlines, loops in Core Animation, the full rate held while a panel moves ([`ios/motion.md`](../ios/motion.md)) | Provisional; measured on an iPhone 18 Pro |
| [0030](0030-ios-working-loops.md) | Four Working loops in the iOS status mark: a mark plays the loop of whoever's work it shows (a thread, a helper), chosen by a stable hash of that id; every loop starts tidy | Replaced by 0037 |
| [0031](0031-bring-your-own-model-account.md) | Bring your own model access: per provider a plan slot and a key slot; an API key for Anthropic or OpenAI, a ChatGPT plan through Sign in with ChatGPT where the deployer turns it on, and a Claude plan only in Claude Code | Provisional |
| [0032](0032-claude-plan-through-claude-code.md) | Anthropic's models run in the unmodified Claude Code, on the plan then the key; a thread's harness follows its model's provider and never changes; a Claude plan connects with a token from `claude setup-token` | Provisional; not yet run against the real service |
| [0033](0033-plans-first-then-the-users-keys.md) | The operator holds no model keys: every call runs on the user's own plan or key, the plan first; a ChatGPT sign-in and an OpenAI key side by side, and a used-up plan's call goes on on the key before any of it is sent | Provisional; built against a fake OpenAI only |
| [0034](0034-ios-thread-as-a-story.md) | The iOS thread reads as a story: the agent's words are the page, each stretch of its work is one sentence that unfolds to its beats and then to the evidence, one live row says what is happening now, and the page is turned only when it must be | Provisional |
| [0035](0035-ios-machine-is-a-block.md) | The iOS machine page is the machine's screen, flat and facing the user; off, it is a solid block in the style of the mark, lying on its back. The terminal is a sheet behind the last line of the machine menu. Replaces how 0024 looks | Replaced by 0037 |
| [0036](0036-ios-live-activity.md) | The iOS Live Activity: one for all threads, plain words and the mark, written whole by the control plane. **Changes a rule**: what a thread is about now goes through Apple and onto the Lock Screen, sealed so that only the phone can read it | Provisional; the owner has yet to confirm the changed rule; not yet run on a phone |
| [0037](0037-ios-one-line.md) | The iOS app's new look: blur means "not now", one line and two dots say what the agent is doing, the thread is words ([spec](../ios/one-line.md)). Replaces the blocks mark and its Metal renderer | The look is the owner's; how it is built is provisional |
| [0038](0038-session-log-in-segments.md) | The session log is stored in segments, so that a turn uploads what it added and not the whole log again; every write still redacts all of it | Decided by the owner; details provisional |
