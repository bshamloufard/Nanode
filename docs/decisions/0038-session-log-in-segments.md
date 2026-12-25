# 0038 The session log is stored in segments

Date: 2026-12-24. Status: decided by the owner; details provisional.

Every capsule write redacts, compresses and uploads the agent's whole
session log, so a thread pays for its length again on every turn. The log is
now stored in segments, so that a turn uploads its end. The contract is
capsule.md, "The session log".

## What it cost

Measured with `capsule::timing::a_turn_by_the_length_of_the_session`, a
release build in a Linux container on an Apple laptop, five turns of 512 KiB
each, the median. The log is made to compress about four to one: half of its
bytes are screenshots. "Whole write" is a capsule of an otherwise empty
workspace against a store on the same machine that answers after 50 ms;
with no log at all it takes 67 ms.

| Log at the start | Read | Redact, compress, hash | Whole write | Uploaded each turn |
|---|---|---|---|---|
| 1 MiB | 1 ms | 9 ms | 78 ms | 0.7 MiB |
| 5 MiB | 3 ms | 19 ms | 92 ms | 1.6 MiB |
| 20 MiB | 15 ms | 55 ms | 163 ms | 5.0 MiB |
| 60 MiB | 51 ms | 164 ms | 422 ms | 14.0 MiB |

So the processor's part is small, and the upload is what grew: a turn that
adds about 0.12 MiB of compressed log sent 14 MiB. Over a thread that
reaches 60 MiB in turns of this size, that is over 800 MiB sent to store
14 MiB, and each superseded copy stays in storage for at least 24 hours.
Nobody waits for the write at the end of a turn, but a pause does.

## What was decided

1. **The log is cut into segments** of 4 MiB: each ends at the first line
   end 4 MiB or more from its start. The cuts are made in the log as the
   harness wrote it, before redaction. The last segment is open; those
   before it are sealed.
2. **The manifest** gains `harness.session_sealed`, the sealed segments in
   order, and `harness.session` becomes the open one. Each blob is what the
   session blob was, an archive of the one file.
3. **The schema is 2 only with `session_sealed`.** A log of one segment gives
   the manifest it always gave, at schema 1, and an old capsule is a log of
   one segment: restoring it needs no path of its own. A manifest whose
   schema and segments disagree is refused.
4. **A sealed segment is compressed once.** On each write the daemon still
   reads the whole log and redacts every segment. It hashes each redacted
   sealed segment, and when the last capsule had one of the same text, that
   blob is used again. Sealed blobs are kept in `capsule/keep/` as bundles
   are, so one that storage has lost can be sent again, and a `repair` write
   checks their bytes first. They take about a quarter of the log's length on
   the machine's disk.
5. **A restore** downloads the segments with the other blobs, joins them and
   goes on as before.

## What it costs now

The same benchmark, which times both ways of storing the log in one run:

| Log at the start | Whole write, one blob | Whole write, segments | Uploaded, one blob | Uploaded, segments (median, most) |
|---|---|---|---|---|
| 1 MiB | 83 ms | 79 ms | 0.7 MiB | 0.7, 1.0 MiB |
| 5 MiB | 98 ms | 82 ms | 1.6 MiB | 0.7, 1.0 MiB |
| 20 MiB | 155 ms | 113 ms | 5.0 MiB | 0.5, 0.7 MiB |
| 60 MiB | 496 ms | 243 ms | 14.0 MiB | 0.6, 1.1 MiB |

What a turn uploads no longer depends on the length of the log. What is left
of the time that does is the read, the redaction and the hash.

## Secrets that become known later

Nothing is remembered as "already redacted". Every write redacts every
segment with the list of values known at that moment, as now, and a blob is
used again only when the redacted text is the same. A value learnt at turn 50
that lies in the segment of turn 3 changes that segment's text, so that one
segment is compressed and uploaded again, and the manifest names the new
blob. The old one goes as an old session blob does: when no kept manifest
(the two newest) names it, the sweep deletes it after 24 hours.

Cuts are made before redaction, so a replaced value does not move the cuts
after it. No value can lie across a cut in a log of JSON lines: a line end
inside a value is written `\n` there.

The same check covers a harness that rewrites its log: what differs is
stored again, and nothing depends on the file only growing.

## What it does not do

- The read, the redaction and the hash still grow with the log. Skipping
  them would mean trusting that a file the agent can write has not changed.
- The caps stay: a log is still cut at 512 MiB, and listed.

## The order of deployment

A control plane that does not know `session_sealed` signs no URL for the
sealed blobs, and takes them for unreferenced. So:

- the daemon writes segments only when `welcome.config.limits` has
  `capsule_session_segment`, their length in bytes. A new daemon under an old
  control plane changes nothing;
- the sandbox image goes first, then the control plane, as deploy.md says;
- going back to an older control plane is not safe for threads with a longer
  log (deploy.md, Going back).

## What was considered and not chosen

- **Send only the bytes added since the last write**, never looking at the
  earlier ones. The least work, but a secret learnt later would stay in the
  stored log, and a rewritten log would be stored wrong.
- **Cut the redacted text.** One late redaction would move every later cut,
  and upload the rest of the log again.
- **Larger or smaller segments.** Each blob is one more storage request in
  every commit, eight at a time. At 4 MiB a turn uploads again at most one
  open segment and what the turn added (about 1 MiB stored, and half that on
  average), and a 60 MiB log is 15 blobs.
- **A faster compression level.** It makes the upload larger, and the
  upload is the larger cost.
