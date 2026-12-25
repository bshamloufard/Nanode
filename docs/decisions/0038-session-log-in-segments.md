# 0038 The session log is stored in segments

Date: 2026-12-24. Status: **proposed**. Only the benchmark is written.

Every capsule write redacts, compresses and uploads the agent's whole
session log, so a thread pays for its length again on every turn. This
proposes to store the log as segments, so that a turn uploads what the turn
added.

## What it costs today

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

So the processor's part is small, and the upload is what grows: a turn that
adds about 0.12 MiB of compressed log sends 14 MiB. Over a thread that
reaches 60 MiB in turns of this size, that is over 800 MiB sent to store
14 MiB, and each superseded copy stays in storage for at least 24 hours.
Nobody waits for the write at the end of a turn, but a pause does.

Of the 164 ms at 60 MiB, 85 are the redaction and a hash of its result, which
this proposal keeps. So it should take the upload to under about 1.2 MiB a
turn at any length, and the processor's part down by about a third only.

## What is proposed

1. **The log is cut into segments** of 4 MiB: each ends at the first line
   end at or after 4 MiB from the previous cut. The cuts are made in the log
   as the harness wrote it, before redaction. The last segment is open;
   those before it are sealed.
2. **The manifest** keeps `harness.session`, which becomes the open segment,
   and gains `harness.session_sealed`, the sealed ones in order:

   ```json
   "harness": {
     "session_sealed": [ { "blob": "sha256:…", "bytes": 981220, "format": "tar+zstd" } ],
     "session": { "blob": "sha256:…", "bytes": 48211, "format": "tar+zstd" }
   }
   ```

   Each blob is what the session blob is now, an archive of the one file.
   The log is their contents, one after another.
3. **`schema` is 2 only when `session_sealed` is there.** A log of one
   segment gives the manifest it gives today, byte for byte, at schema 1.
   A reader that knows only schema 1 refuses a longer log's manifest, and
   does not restore its end as if it were the whole.
4. **A sealed segment is compressed once.** On each write the daemon still
   reads the whole log and redacts every segment. It hashes each redacted
   segment, and when the last capsule had a segment of the same text, that
   blob is used again. Sealed blobs are kept in `capsule/keep/` as bundles
   are, so one that storage has lost can be sent again, and a `repair` write
   checks their bytes first.
5. **A restore** downloads the segments with the other blobs, joins them and
   goes on as now. A manifest without `session_sealed` is a log of one
   segment, so an old capsule needs no path of its own.

## Secrets that become known later

Nothing is remembered as "already redacted". Every write redacts every
segment with the list of values known at that moment, as now, and a blob is
used again only when the redacted text is the same. A value learnt at turn 50
that lies in the segment of turn 3 changes that segment's text, so that one
segment is compressed and uploaded again, and the manifest names the new
blob. The old one goes as an old session blob does now: when no kept manifest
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

A control plane that does not know `session_sealed` would take the sealed
blobs for unreferenced and **delete them after 24 hours**. So:

- the daemon writes segments only when `welcome.config.limits` has
  `capsule_session_segment` (their size in bytes). Without it the log is one
  blob, as now. A new daemon under an old control plane therefore changes
  nothing;
- the sandbox image goes first, then the control plane, as deploy.md says;
- once a control plane has sent the limit, going back to one that does not
  know segments is not safe for threads with a longer log.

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
