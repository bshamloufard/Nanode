# 0017 Rules for many threads, decided after the phase 4 reviews

Date: 2026-12-03. Status: provisional.

Phase 4 added meters, budgets, a queue and push. Its reviews found places
where a sandbox, or one user, could cost more than the limits say. These
are the rules chosen, each with its reason. The contracts (`data-model.md`,
`client-protocol.md`, `daemon-protocol.md`) say the same. The findings and
the decision on each are in `docs/history/reports/phase-4/`.

The principle of 0016 stands: a machine that holds the only copy of a
user's work is never destroyed. This phase adds a second: **nothing a
sandbox does can cost its user, another user or the operator more than the
limits say.**

1. **A slot is a running machine.** A thread holds a slot while it is
   `waking`, `active` or `pausing`, or has a machine that is neither paused
   nor destroyed. Both caps (per user, and `NANODE_MAX_SANDBOXES` for the
   whole service) count the same thing. *Why:* a slot given back before its
   machine was gone let a user run more machines than their cap, and the
   service more than the provider's quota.
2. **A full provider is waited for by time.** After a provider says it has
   no room, the thread waits and tries again: 15 seconds, doubling to
   5 minutes. A wake with a user's message waiting fails after an hour of
   this, keeping its machine. A wake nobody is waiting on (a repair) never
   fails for this reason. Nothing is destroyed because a provider is full.
   *Why:* three tries in about a minute failed every thread that started
   while a provider was briefly full, and one path destroyed a paused
   machine.
3. **"Work no capsule has" is one test:** the capsule is stale, or the
   latest capsule is incomplete. A resume error uses it to decide between
   keeping and destroying.
4. **Only inputs keep a machine running.** A daemon may open a turn only
   for an input that is still owed one. A turn that serves no input does
   not move the idle clock. An input a connected daemon has not taken
   within ten minutes is cancelled by the control plane with a notice, and
   the thread is paused and marked failed; the user's next message starts
   it again. *Why:* a daemon that had been taken over could keep its
   machine, and its slot, for ever.
   *Amended 2026-12-06:* the user sees the rule at work and can act on it.
   A thread shows when its machine pauses if nothing uses it first
   (`pauses_at`) and, once paused, when it is shut down (`shuts_down_at`);
   the user can pause an idle machine at once (`POST …/pause`), by the same
   path as an idle pause, but never in the middle of a turn. The default
   idle time is five minutes, not ten.
5. **The service-wide cap is shared.** The next free slot goes to the
   waiting user who holds the fewest. While another user waits, an idle
   thread of a user above their share is paused after a minute instead of
   after the user's idle time. Open turns are never interrupted.
6. **A model call cut short is charged by estimate.** When a stream ends
   without the provider's final count, output is charged at one token per
   three bytes of content sent: never less than the provider had reported,
   never more than the request's `max_tokens`. The row is marked
   `estimated` and keeps the provider's request id. The provider is not
   kept generating after the client has gone. *Why:* closing the connection
   one event before the end made the output free.
7. **Four model calls per thread at a time.** A fifth is refused with a
   429 the harness retries. A budget can be passed by at most the calls in
   flight.
8. **A machine with no price stops the service at start.**
9. **A machine's time belongs to the month it was in**, measured by the
   database's clock.
10. **Push is rationed per user.** Ten devices; a queue of 32 of the user's
    own; one push in flight; a newer push for the same thread and kind
    replaces an older one still waiting; about one a second after a burst
    of five. The bundle id must be one the operator configured
    (`APNS_TOPICS`). A token Apple calls dead is removed; a topic Apple
    refuses is the operator's mistake and removes nothing.
11. **The daemon waits for a turn it knows is coming.** A model call that
    arrives after a prompt was handed to the harness, but before the
    daemon has seen the turn open, waits up to two seconds so that it
    carries its turn. *Why:* a turn's first call could be recorded against
    no turn, and the turn then reported no model calls.

## What this costs

- Rule 1: a machine that cannot be destroyed holds its slot until the
  hourly sweep.
- Rule 2: a thread can wait an hour before its user is told it failed. The
  notice `provider_busy` says it is waiting.
- Rule 4: a daemon that is alive but stuck fails its thread after ten
  minutes with an input waiting.
- Rule 6 rests on a guess. The provider's documentation says a request the
  client leaves "is still charged" and does not say how much, or whether
  generation stops. Estimated rows are marked so they can be compared with
  a real bill.
- Rule 7: an agent that starts more than four model calls at once sees
  them retried.
- Rule 10: pushes are sent at most once and are lost when the control
  plane restarts.
