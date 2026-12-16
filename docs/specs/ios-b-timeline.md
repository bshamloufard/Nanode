# Spec: the timeline reducer

iOS build plan, phase B. Part of `NanodeSync` in `ios/NanodeKit`: pure,
no I/O, tested with `swift test` on the Mac. Read
`docs/decisions/0022-ios-app-architecture.md`, `docs/contracts/events.md`
and `docs/ios-handoff.md` section 6 ("Thread") first.

## What

`ThreadTimeline`: a value that is fed a thread's events in `seq` order
(and can be fed an older page in front) and holds what the thread screen
shows. It never looks at the network or the clock, and it is rebuilt
from stored events whenever the app wants; nothing in it is stored.

- **Entries, in log order,** each with a stable id (derived from the
  event's `seq` or the item's id, so a row keeps its identity while it
  streams and when older events are put in front):
  - a user message (`message.user`): text, mode, its `seq`, its fate;
  - a trigger (`trigger.received`): summary, source, text, `run_url`
    when `ref` has one, its fate;
  - an agent message, a reasoning item, a tool call (from
    `item.started`, replaced whole by `item.completed`): open or
    completed, and, for an item of a turn that ended without its
    `item.completed`, interrupted;
  - an approval (`approval.requested`, joined to its
    `approval.resolved`): pending, or the decision and who made it;
  - an artifact (`artifact.created`);
  - a notice; a pushed ref (`git.pushed`, linked to its approval);
  - a quiet line for `thread.state` (with its reason),
    `thread.restored`, and nothing for `capsule.written`;
  - a compaction (`context.compacted`: the tokens before and after);
  - how a turn ended (`turn.completed`: status, `aborted_by`, the
    error's code and message, the turn's cost).
  - An event of an unknown type adds no entry. An item of an unknown
    kind is a generic step with its title.
- **An input's fate** (`events.md`, Conversation): queued until its
  `seq` appears in a `turn.started.input_seqs`, an
  `input.consumed.input_seq` or an `input.cancelled.input_seqs` (with
  the reason). An input that came while a turn was open also says which
  event settled it (`heardSeq`): that is where in the thread the agent
  heard it, and where the interface puts it.
- **Summary state:** the open turn (its id and when it started, from the
  event's `ts`), or none. A turn whose `turn.started` is in an older page
  not held is known from what the agent does in it (`item.*`,
  `context.compacted`, `input.consumed`: each names the open turn and no
  other), without its start. Then the pending approvals, oldest first; the
  artifacts; the terminals and the desktop state as the events give
  them (the engine overlays `caught_up`); the thread's header from
  `thread.created`; the highest `seq` held and the lowest.
- **Streaming text** is not the reducer's: the caller overlays the
  engine's held text on an open item by item id and delta kind. The
  reducer exposes which items are open and of what kind.
- **Grouping is the interface's**, not the reducer's: entries stay one
  per event or item.
- `apply(_ event:)` for the next event, `prepend(_ events:)` for an older
  page (fates and joins must come out the same as if all events had been
  applied in order), and `init(events:)`.

## How we will know it works

- A scripted conversation built from the fixture events and from
  hand-written ones covers each entry and each fate; applying it in one
  go, event by event, and as "newest half, then the older half in front"
  gives equal timelines.
- A turn closed by the control plane (`turn.completed` with open items)
  marks them interrupted.
- An approval requested and resolved, requested and still pending, and
  resolved with its request not held (an older page not loaded) each
  render sensibly; the last adds nothing until the request arrives.
- Unknown event types and item kinds do not throw and do not add broken
  entries.

## What it must not break

`ThreadLog` stays as ported. The reducer does not decide what is
applied; it is given only events `ThreadLog` applied.
