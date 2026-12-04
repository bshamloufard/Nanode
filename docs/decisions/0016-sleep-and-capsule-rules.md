# 0016 Rules for sleep and the capsule, decided after the phase 3 reviews

Date: 2026-12-03. Status: provisional.

The phase 3 reviews found places where the contracts did not say what
should happen. These are the rules chosen, each with its reason. The
contracts (`docs/contracts/capsule.md`, `daemon-protocol.md`,
`data-model.md`) now say the same.

The principle behind all of them: **a machine that holds the only copy of
a user's work is never destroyed.** A thread may cost money for longer than
it should, or wait longer than it should, but it does not lose work.

1. **A restore is offered until it is acknowledged.** While a restore is
   pending, every `welcome` on that generation carries it. The daemon
   ignores one it is already running, answers again for one it finished,
   and starts over (after clearing what it left) for one an earlier process
   began. *Why:* a daemon that reconnected mid-restore was otherwise left
   with half a workspace and told nothing.
2. **A bad capsule is repaired, not looped on.** When a blob is missing or
   does not match its name, the control plane forgets it and asks the
   daemon for a `capsule.write` with reason `repair`, which the daemon
   never skips. Repeated failures back off, doubling up to 24 hours, with
   one notice (`capsule_failing`). *Why:* the thread otherwise woke its
   machine every idle interval for ever.
3. **Idle is measured from work.** The idle clock runs from the end of the
   last turn or the last client input, whichever is later. *Why:* a daemon
   could otherwise keep its own machine running by reporting activity.
4. **A resume error never destroys a machine with unsaved work.** If a
   thread's capsule is stale and its machine fails to resume, the machine
   is kept, the resume is retried with backoff, and a thread that runs out
   of attempts is `failed` with its machine still there.
5. **An incomplete capsule never lets a machine be destroyed.** A capsule
   that lists something it could not carry (`omitted` with reason
   `not_captured`) verifies as incomplete: the thread stays warm, with the
   notice `capsule_incomplete`. *Why:* going cold would silently drop the
   listed paths.
6. **Every lifecycle entry point names the generation it saw**, and acts
   only if the thread is still on it. *Why:* a message from an old machine
   could otherwise move a thread that has since been restored elsewhere.
7. **No storage call inside a database transaction**; at most 2,048 blobs
   per `capsule.begin`; one capsule request per daemon connection at a
   time. *Why:* one sandbox could otherwise hold every database connection
   the control plane has.
8. **An upload URL is good for one size.** A presigned PUT signs
   `content-length`. Signed URLs are never stored.
9. **Nested repositories are captured** as repositories of their own, up to
   256 per workspace; what cannot be captured is listed, never dropped
   silently.
10. **A capsule never depends on a remote the next machine cannot reach.**
    Only the thread's own repository counts as a remote a restore may clone
    from. For any other remote the git bundle is complete.
11. **The thread's owner is checked by triggers, not a foreign key.** A
    foreign key from `threads` to the users table made Postgres take a lock
    on the user row on some updates, which deadlocked against deleting the
    user. Two triggers keep the same guarantee (a thread's user exists; a
    deleted user's threads go).

## What this costs

- Rules 4 and 5 mean a thread can hold a paused machine, which is billed
  for its disk, until someone looks. The notice says so. Phase 4's usage
  view will show the cost.
- Rule 10 makes capsules of threads with unusual remotes larger.
- Known limits of what a capsule carries are listed in capsule.md under
  "Known limits".
