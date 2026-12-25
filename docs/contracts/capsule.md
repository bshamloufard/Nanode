# Capsule

The capsule is a thread's portable memory: everything needed to rebuild the
thread in a brand-new VM on any provider, and nothing else. It is the source
of truth for a cold thread.

## What is in it

| Part | Contents |
|---|---|
| Conversation | The harness session log, with secret values redacted (daemon-protocol.md, Secrets), and the latest compaction summary when there is one |
| Workspace | Per repository: remote URL, base commit, branch, head commit, and a git bundle holding the commits since the base plus two work-in-progress commits (the index, and the tracked files as they are on disk); untracked files under a size cap. Files in the workspace outside any repository, under the same caps. |
| Environment recipe | Base image name, setup script, and the tools installed since the base image |
| Agent notes | `notes.md`, kept current by the agent: what it was doing, what it decided, what comes next |
| Manifest | Schema version, part list with checksums and sizes, the event `seq` and input mark at capture |

Left out on purpose, and listed in the manifest's `omitted` so a restore can
say what is missing:

| Not captured | `omitted.reason` |
|---|---|
| Files over `untracked_file_cap` (default 5 MiB), or past `untracked_total_cap` (default 50 MiB) in all | `over_file_cap`, `over_total_cap` |
| Untracked or loose files matching the deny list: `.env*`, `*.pem`, `*.key`, `id_*`, `.netrc`, `.git-credentials`, and the daemon's own token files | `secret_file` |
| Files ignored by `.gitignore` (one entry per ignored path as `git status --ignored --porcelain` lists it) | `ignored` |
| Dependency caches and build output outside any repository (`node_modules`, `target`, `.venv`, `__pycache__`, `.cache`) | `cache` |
| Stashes | `stash` |
| Local branches other than the current one | `branch` |
| Submodule contents (the submodule commit recorded in the parent is kept) | `submodule` |
| Git LFS objects (the pointer files are kept) | `lfs` |
| A repository inside another that its parent tracks files in, or that lies in a skipped directory such as `node_modules` | `nested_repo` |
| What could not be carried: a repository that failed to capture, took too long or would pass a size cap, a repository's untracked files when packing them failed, the end of a session log past the blob cap, notes that cannot be read, a file whose name is not UTF-8. `detail` says why. | `not_captured` |
| Entries past 1,000, or past 1 MiB of entries: one entry at path `.` whose `detail` counts them | `not_listed` |

A capsule with a `not_captured` entry is **incomplete**: it restores, but
not everything the machine holds. A thread whose latest capsule is
incomplete is never archived (data-model.md), so its machine, which holds
the only full copy, is kept.

The capsule writer never reads environment variables into the capsule. The
deny list applies to untracked and loose files; a file the repository tracks
is part of its commits.

## Storage layout

```
capsules/{user_id}/{thread_id}/blobs/{sha256}          one object per part, content-addressed
capsules/{user_id}/{thread_id}/manifests/{n}.json      the manifest for capsule n
```

Parts are content-addressed so a part that did not change since the last
capsule is not uploaded again. Every blob is at most 512 MiB, and a capsule
at most 2 GiB in all (daemon-protocol.md, Quotas). Blobs are zstd-compressed
tar archives, git bundles or plain files, as the manifest says.

The control plane keeps its record of blobs in Postgres (`capsule_blobs`,
data-model.md): which exist, their size as storage reports it, whether their
checksum has been verified, and since when no retained manifest refers to
them. It keeps the two newest manifests per thread. A blob that no retained
manifest refers to is deleted by the sweep once it has been unreferenced for
24 hours, which leaves any capsule write in progress time to finish. Begin,
commit and sweep each record what they do under the thread's advisory lock,
so their records never interleave, and none holds a database transaction
across a storage call. The sweep marks the blobs it will delete under the
lock, deletes them outside it, then removes their rows; a commit reads
storage first and refuses (`blob_missing`) a blob marked for deletion, or
reads again if a sweep step ran in the meantime.

## Manifest

```json
{
  "schema": 1,
  "thread_id": "…",
  "n": 7,
  "created_at": "2026-12-03T01:02:03.123Z",
  "at_seq": 118,
  "last_input_seq": 97,
  "consumed_input_seqs": [99],
  "daemon_version": "0.1.0",
  "harness": {
    "name": "pi",
    "version": "…",
    "session": { "blob": "sha256:…", "bytes": 48211, "format": "tar+zstd" },
    "session_id": "…"
  },
  "repos": [
    {
      "path": "web",
      "remote": "https://github.com/acme/web.git",
      "base_branch": "main",
      "base_commit": "4f2a…",
      "branch": "nanode/fix-flaky-login",
      "head_commit": "9c1e…",
      "pushed": false,
      "bundle": { "blob": "sha256:…", "bytes": 10422, "format": "git-bundle" },
      "wip_index_commit": "a71b…",
      "wip_worktree_commit": "0d3c…",
      "untracked": { "blob": "sha256:…", "bytes": 2048, "format": "tar+zstd", "files": 3 }
    }
  ],
  "loose_files": { "blob": "sha256:…", "bytes": 512, "format": "tar+zstd", "files": 1 },
  "env": {
    "base_image": "nanode-base:2026-12-01",
    "setup_script": { "blob": "sha256:…", "bytes": 212, "format": "text" },
    "installed": { "apt": ["ripgrep"], "npm_global": ["pnpm@9"], "pip": [], "steps": ["curl -fsSL https://bun.sh/install | bash"] }
  },
  "notes": { "blob": "sha256:…", "bytes": 640, "format": "text" },
  "omitted": [ { "path": "web/data/big.sqlite", "reason": "over_file_cap", "bytes": 73400320 },
               { "path": "web/.env", "reason": "secret_file" } ],
  "total_bytes": 62045
}
```

Field notes:

- `schema` is 2 with `harness.session_sealed`, and 1 without. A manifest in
  which the two disagree is refused, by a commit and by a restore: something
  that does not know the field dropped it, and `session` is then the end of a
  log and not a log.
- `harness.session` is the session log, or its end when the manifest has
  `harness.session_sealed` ("The session log", below).
- `n` is assigned by the control plane. The daemon sends the manifest
  without it, and the stored manifest has it.
- `at_seq` is the `seq` of the last event the control plane had acknowledged
  to the daemon when the capsule was captured. A restored thread's history
  continues from the control plane's log, not from this number; it is a
  consistency marker.
- `last_input_seq` is the daemon's input mark at capture (events.md,
  guarantee 12), and `consumed_input_seqs` the inputs above it that were
  already consumed (omitted when there are none). After a restore the daemon
  drops inputs at or below the mark and those listed.
- `remote` is the canonical GitHub URL, as the repository's configuration
  shows it; git reaches it through the control plane's proxy
  (daemon-protocol.md, Git). It is omitted for a repository without a
  remote.
- `base_commit` is the merge base of `head_commit` with the remote's
  `base_branch`. It is omitted, with `base_branch`, when there is no remote
  or no merge base can be found.
- `branch` is omitted when HEAD is detached. `head_commit` is omitted when
  the repository has no commits.
- `warnings`, on a repository, lists what could not be carried
  (`merge_state_dropped`); it is omitted when empty. A restore repeats them
  in `restore.done.warnings`.
- `pushed` records whether `head_commit` was on the remote under `branch`
  at capture. It is informational; a restore never depends on it.
- `bundle` is always present. It holds the refs `refs/nanode/head`
  (`head_commit`), `refs/nanode/wip-index` (`wip_index_commit`) and
  `refs/nanode/wip-worktree` (`wip_worktree_commit`), with `base_commit` as
  its only prerequisite. Without a `base_commit` the bundle is complete and
  has no prerequisite. A restore takes the work from the bundle and only
  `base_commit` from the remote, so a deleted or force-moved remote branch
  cannot break it.
- `wip_index_commit` is a commit whose tree is the index and whose parent is
  `head_commit`. `wip_worktree_commit` is a commit whose tree is every
  tracked file as it is on disk and whose parent is `wip_index_commit`.
  Together they keep binary files, file modes, deletions and the split
  between staged and unstaged changes.
- At most 256 repositories are captured. A repository inside another one
  that is not a submodule is captured as an entry of its own and restored
  after its parent; entries are in path order.
- `untracked` holds files `git ls-files --others --exclude-standard` lists,
  within the caps. `loose_files` holds files in the workspace outside any
  repository, within the same caps; both are omitted when empty.
- `env.installed` has `apt`, `npm_global`, `pip` and `steps`. `steps` are
  commands the agent recorded with the `record_setup_step` tool. The others
  are found by comparing package lists with the base image's.
- `notes` and `env.setup_script` are omitted when there is none.
- `total_bytes` is the sum of the stored sizes of every blob the manifest
  refers to.
- `running_tasks` lists the background tasks running at capture
  (harness-pi.md, Background tasks), each `{task_id, title, command,
  notify, started_at}`, with `title` and `command` scrubbed of secrets as
  `task.started` carries them; omitted when none. A restore reports each
  as `lost`: the machine it ran on is gone.
- `omitted` entries are `{path, reason, bytes?, detail?}`, with the reasons
  in the table above. `detail` names the stash, branch or LFS object count.
- A `blob` reference is `sha256:` plus the lower-case hex digest of the
  stored bytes. `bytes` is the stored size.

Unknown fields are ignored by readers. A reader refuses a manifest whose
`schema` is higher than it knows.

### The session log

A log that grows by a turn is not stored whole again (decision 0038). It is
cut into segments, and all but the last are **sealed**: the lines added
later do not change them. The manifest then has schema 2 and

```json
"harness": {
  "session_sealed": [ { "blob": "sha256:…", "bytes": 981220, "format": "tar+zstd" } ],
  "session": { "blob": "sha256:…", "bytes": 48211, "format": "tar+zstd" }
}
```

- Each blob is an archive of one file, under the log's name, holding a part
  of the log. The log is the contents of `session_sealed`, in order, and then
  of `session`. All have the same file name.
- A segment is sealed at the first line end `capsule_session_segment` bytes
  or more from its start (daemon-protocol.md, `welcome`), once there are
  lines after it. Lengths are those of the log on the machine, before
  redaction. A reader does not depend on where the cuts are.
- There are at most 1,024 sealed segments; the rest of a longer log is in
  `session`.
- A log of one segment has no `session_sealed`, and its manifest has
  schema 1.
- The daemon writes segments only when `welcome` gave
  `capsule_session_segment`. A control plane that does not know
  `session_sealed` would sign no URL for the sealed blobs, and sweep them as
  unreferenced.

## Writing

The daemon writes a capsule:

- at the end of every agent turn;
- when the control plane asks (`capsule.write`), which it does before every
  pause; and
- every 10 minutes while a turn is open, counted from the last capsule.

Capsule writes run one at a time. Once a write has started it runs to the
end in the background, whatever else happens (a new turn starts, inputs
arrive). A write asked for while another is running starts when that one
ends; several such requests become one write.

While writes succeed, losing the sandbox loses at most the work since the
end of the previous turn, or ten minutes of a long turn. When a write fails
the previous capsule stays in force, and the loss grows until a write
succeeds (data-model.md, `capsule_stale`).

Steps:

1. Build each part into a temporary file and hash it. For each repository:
   1. Record `head_commit` and `branch`; fetch `base_branch` from the remote
      and compute `base_commit` (if the fetch fails, omit it: a restore
      could not count on that commit either). Only the
      thread's own repository (`welcome.config.repo`) is a remote a restore
      can count on: for any other `origin`, `base_commit` is omitted, so
      the bundle is complete. The remote is asked while steps 2 to 4 run.
   2. `wip_index_commit`: `git write-tree`, then `git commit-tree` with
      parent `head_commit`. An index with unmerged entries (a merge, rebase
      or cherry-pick stopped on conflicts) has no tree: the daemon then uses
      the tree of step 3 for this commit too and records the warning
      `merge_state_dropped` for the repository. The files keep their
      conflict markers; the in-progress operation itself is not carried.
   3. `wip_worktree_commit`: copy the index to a temporary file, and with
      `GIT_INDEX_FILE` pointing at it run `git add -u` and `git write-tree`,
      then `git commit-tree` with parent `wip_index_commit`.
   4. Both commits use author and committer `nanode <nanode@invalid>` and
      the committer date of `head_commit`, so an unchanged workspace yields
      the same commit ids. In a repository with no commits yet there is no
      `head_commit`: it is omitted, `wip_index_commit` has no parent, the
      date is the Unix epoch, and the bundle holds the two wip refs only.
   5. Point the three `refs/nanode/*` refs at their commits and
      `git bundle create` with them, excluding `base_commit` when there is
      one. If the three commits are the same as in the last capsule, reuse
      its bundle blob.
   6. Archive the untracked files and record `omitted`.
2. Copy the harness session log up to its last complete line, in segments
   when the control plane knows them, redacting secret values. Every write
   redacts every segment with the values known then, and reuses the last
   capsule's blob of a sealed segment only when the redacted text is the
   same. So a value learnt after a segment was sealed is taken out of it at
   the next write.
   The package lists of `env.installed` are read while steps 1 and 2 run.
3. Ask the control plane which blobs it lacks (`capsule.begin`); receive a
   short-lived upload URL for each missing one, valid for that one key.
4. Upload the missing blobs, up to four at a time.
5. Send the manifest (`capsule.commit`). The control plane validates it
   (below), assigns `n`, stores the manifest, moves the thread's `capsule_n`
   forward, clears `capsule_stale`, mirrors `last_input_seq`, and appends
   `capsule.written`.

A capsule exists only once step 5 succeeds. A failure at any step leaves the
previous capsule in force. The daemon skips the write when nothing changed
since the last capsule (same commits, same part hashes, same input mark),
except a write asked for with reason `repair`, which is never skipped.

A write degrades before it fails. What would pass the per-blob or
per-capsule cap is left out whole and listed as `not_captured` (the
largest repositories first; a session log keeps its beginning, cut at a
line), so that one oversized file cannot stop every later capsule. Time is
bounded the same way: each local git command and each file operation has 2
minutes (the fetch of the base branch 1 minute), and all repositories
together 3. A repository that passes its time (a clean filter that hangs)
or that comes after the 3 minutes is listed as `not_captured`, with the
reason in `detail`, and the rest is captured.

**Validation on commit.** The control plane checks that the daemon's
generation is still the thread's and that the thread is `active`,
`pausing`, or `waking` with its restore done (else `thread_not_running`,
which `capsule.begin` checks too); that `thread_id` is the thread of the
daemon's token; that `schema` is known and agrees with `session_sealed`
(Manifest, field notes); that every blob reference has the form above; and
that every referenced blob exists in storage under this thread's prefix,
taking its size from storage, not from the manifest, which must agree (read
before it takes the thread's advisory lock, and checked against the sweep
under it). It enforces the per-blob and per-capsule caps on those sizes. It
never fetches a URL found in a manifest. A failed check is `thread_not_running`,
`manifest_invalid`, `blob_missing`, `blob_too_large` or `quota_exceeded`.
A commit recorded just as the thread starts deleting takes back the
manifest copy it stored, so no object outlives the thread.

## Restoring

Given a manifest and a fresh VM built from `env.base_image`, with a daemon
that has just connected (`welcome.restore`):

0. Record "restore of n in progress" before writing anything. A daemon
   that finds an unfinished restore from an earlier run clears the
   workspace and the session directory and starts over.
1. Download every blob, up to four at a time, and verify its checksum and
   size, retrying a failed download up to three times.
2. For each repository, with the agent's git configuration already in place
   (daemon-protocol.md, Git). The first of these needs no blob, so for a
   repository inside no other it may run while step 1 does; nothing else of
   this step starts before every blob is checked:
   1. With a `remote` and a `base_commit`:
      `git clone --no-checkout <remote> <path>`, and if `base_commit` is
      absent from the clone, `git fetch origin <base_commit>`. Without a
      `base_commit` (the bundle is complete): `git init <path>`, and set
      `origin` to `remote` when there is one; there are then no
      `origin/*` refs until the next fetch. A clone that fails falls back
      to the same path when the bundle is complete.
   2. `git bundle verify`, then
      `git fetch <bundle> 'refs/nanode/*:refs/nanode/*'`.
   3. With a `branch`: `git checkout -B <branch> <head_commit>`. Without:
      `git checkout --detach <head_commit>`. Without a `head_commit`:
      `git symbolic-ref HEAD refs/heads/<branch>`, leaving the branch
      unborn.
   4. `git read-tree --reset -u <wip_worktree_commit>`: tracked files on
      disk are as they were, including deletions. (Restoring the files with
      `git restore --worktree` after setting the index would leave a file
      whose deletion was staged, and the old name of a staged rename, on
      disk as untracked files.)
   5. `git read-tree <wip_index_commit>`: the index is as it was, and the
      files on disk are untouched.
   6. Delete the three `refs/nanode/*` refs.
   7. Unpack `untracked` into the repository.
3. Unpack `loose_files` into the workspace.
4. Put back `notes.md` (when the manifest has `notes`) and the harness
   session (its segments joined), set the input mark from `last_input_seq`
   and `consumed_input_seqs`, report each of `running_tasks` lost, and start
   the harness resuming that session.
5. Send `restore.done` with the manifest's `n` and the input mark; its
   `warnings` name every `not_captured` and `nested_repo` entry. If
   `omitted` has `secret_file` entries, post a `notice`
   (`files_not_restored`) naming them. The control plane offers the
   restore in every `welcome` until it has recorded `restore.done`; a
   daemon offered a restore it is running ignores the repeat, and one
   offered a restore it has finished sends its `restore.done` again.
6. In the background, as the agent's user, run the environment recipe: the
   setup script (when there is one), then the recorded installs in the
   order `apt`, `npm_global`, `pip`, `steps`, each under a 10-minute
   timeout. A failing step posts a `notice` (`setup_step_failed`) and does
   not stop the others. The thread accepts input meanwhile.

**Unpacking.** Every tar part is unpacked with these rules: an entry with an
absolute path, a `..` component, or of type device, socket or FIFO is
refused; no entry is written through a symlink, whether the symlink was on
disk or came earlier in the archive. Refused entries are skipped and listed
in `restore.done.warnings`.

If any of steps 1 to 4 fails, `restore.done` reports `ok: false`. The
control plane destroys that VM and restores manifest `n − 1` into a new one,
posting a `notice` (`restored_older_capsule`). If there is no `n − 1`, or it
fails too, the thread is marked `failed`.

## Known limits

What a restore does not reproduce exactly:

- A file added with intent to add (`git add -N`) comes back untracked,
  with its content.
- A file stored with CRLF under `text` or `eol` attributes comes back with
  LF line endings in the working tree.
- A sparse checkout comes back fully checked out, and edits to
  skip-worktree files are lost. The assume-unchanged and skip-worktree
  flags are not kept.
- A nested repository that is a linked worktree of another comes back as
  an independent repository.
- A complete bundle (another remote, or a base that could not be fetched)
  can be large, and is then left out as `not_captured`.
- A session log cut at the blob cap resumes the harness from an earlier
  point.

## Verify before destroy

Archiving (data-model.md) destroys a sandbox only after the latest capsule
is proven readable: the control plane streams every blob of that manifest
whose checksum it has not yet verified, computes its SHA-256 and compares it
with the name. Each match is recorded, so a blob is verified once. A
missing blob or a mismatch means the capsule cannot be trusted; the thread
is handled as `capsule_stale` and nothing is destroyed. The control plane
deletes a mismatching object and forgets the blob's recorded size, so the
next `capsule.begin` asks for it again, and asks the daemon for a
`capsule.write` with reason `repair` (daemon-protocol.md). When every blob
matches but the manifest lists a `not_captured` entry, the capsule is
incomplete: nothing is destroyed either, and the thread waits for a later
capsule (data-model.md, Archiving destroys nothing unverified).

A commit that finds an object of the wrong size deletes it, so the next
`capsule.begin` asks for it again, when no commit has recorded that blob
and its size is not the one `capsule.begin` was told; otherwise the
manifest is what is wrong and the object stays.

## The restore test

The exit test for phase 3, and a regression test afterwards:

1. Run a turn that edits a repository and leaves staged changes, unstaged
   changes (including a binary file and a file mode change), a deleted
   tracked file, untracked files, and a `.env` file.
2. Let the thread go cold. Confirm the provider reports no sandbox for it.
3. Send a message asking what the agent was doing.
4. In the new VM, confirm: the branch and head commit match; `git diff
   --cached` and `git diff` match the originals; the untracked files are
   there and the `.env` file is not, with a `files_not_restored` notice; the
   harness receives the earlier conversation; the agent's notes are present;
   the project's tests run.
