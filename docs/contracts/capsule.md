# Capsule

The capsule is a thread's portable memory: everything needed to rebuild the
thread in a brand-new VM on any provider, and nothing else. It is the source
of truth for a cold thread.

## What is in it

| Part | Contents |
|---|---|
| Conversation | The harness session log, and the latest compaction summary when there is one |
| Workspace | Per repository: remote URL, base commit, work branch (pushed, or bundled), uncommitted changes as a patch, untracked files under a size cap |
| Environment recipe | Base image name, setup script, and the tools installed since the base image |
| Agent notes | `notes.md`, kept current by the agent: what it was doing, what it decided, what comes next |
| Manifest | Schema version, part list with checksums and sizes, the event `seq` at capture |

Left out on purpose: dependency caches (`node_modules`, `target`, `.venv`
and the like), build output, browser profiles, anything matched by
`.gitignore` beyond the untracked-file cap, and **every secret**. The
capsule writer never reads environment variables into the capsule, and
skips files named in its deny list (`.env*`, `*.pem`, `*.key`, `id_*`,
`.netrc`, `.git-credentials`, and the daemon's own token files).

## Storage layout

```
capsules/{user_id}/{thread_id}/blobs/{sha256}          one object per part, content-addressed
capsules/{user_id}/{thread_id}/manifests/{n}.json      the manifest for capsule n
```

Parts are content-addressed so a part that did not change since the last
capsule (usually the repository bundle) is not uploaded again. The control
plane keeps the two newest manifests per thread and deletes blobs that
neither refers to.

Every blob is at most 512 MiB. Blobs are zstd-compressed tar archives or
plain files, as the manifest says.

## Manifest

```json
{
  "schema": 1,
  "thread_id": "…",
  "n": 7,
  "created_at": "2026-12-03T01:02:03.123Z",
  "at_seq": 118,
  "last_input_seq": 97,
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
      "patch": { "blob": "sha256:…", "bytes": 731, "format": "git-diff-binary" },
      "untracked": { "blob": "sha256:…", "bytes": 2048, "format": "tar+zstd", "files": 3 }
    }
  ],
  "env": {
    "base_image": "nanode-base:2026-12-01",
    "setup_script": { "blob": "sha256:…", "bytes": 212, "format": "text" },
    "installed": { "apt": ["ripgrep"], "npm_global": ["pnpm@9"], "pip": [], "steps": ["curl -fsSL https://bun.sh/install | bash"] }
  },
  "notes": { "blob": "sha256:…", "bytes": 640, "format": "text" },
  "omitted": [ { "path": "web/data/big.sqlite", "reason": "over_file_cap", "bytes": 73400320 } ],
  "total_bytes": 62264
}
```

Field notes:

- `at_seq` is the `seq` of the last event the control plane had acknowledged
  to the daemon when the capsule was captured. A restored thread's history
  continues from the control plane's log, not from this number; it is a
  consistency marker.
- `last_input_seq` is the highest input the harness had accepted. After a
  restore the daemon ignores inputs at or below it.
- `pushed: true` means `head_commit` is reachable on the remote under
  `branch`, so no bundle is needed. Otherwise `bundle` holds
  `base_commit..branch`.
- `patch` is `git diff --binary HEAD` (staged and unstaged together). The
  split between staged and unstaged is not preserved.
- `untracked` holds files `git ls-files --others --exclude-standard` lists,
  each at most `untracked_file_cap` (default 5 MiB) and at most
  `untracked_total_cap` (default 50 MiB) in all; anything over goes to
  `omitted`.
- `env.installed.steps` are commands the agent recorded with the
  `record_setup_step` tool. The others are found by comparing package lists
  with the base image's.
- A `blob` reference is `sha256:` plus the lower-case hex digest of the
  stored bytes. `bytes` is the stored size.

Unknown fields are ignored by readers. A reader refuses a manifest whose
`schema` is higher than it knows.

## Writing

The daemon writes a capsule:

- at the end of every agent turn, and
- when the control plane asks, which it does before every pause.

A crash therefore never loses more than one turn.

Steps:

1. Build each part into a temporary file and hash it.
2. Ask the control plane which blobs it lacks (`capsule.begin`); receive a
   short-lived upload URL for each missing one.
3. Upload the missing blobs.
4. Send the manifest (`capsule.commit`). The control plane checks every
   referenced blob exists with the stated size, stores the manifest, moves
   the thread's `capsule_n` forward, and appends `capsule.written`.

A capsule exists only once step 4 succeeds. A failure at any step leaves the
previous capsule in force. The daemon skips the write when nothing changed
since the last capsule (same part hashes and same `last_input_seq`).

Writing must not block the next turn: an input that arrives while a capsule
is being written is delivered at once, and the write in progress is
abandoned in favour of the one at the end of the new turn, unless the
control plane asked for it.

## Restoring

Given a manifest and a fresh VM built from `env.base_image`, with a daemon
that has just connected:

1. Download and verify every blob (checksum and size).
2. For each repository: clone `remote` and check out `base_commit`; if a
   bundle is present, fetch `branch` from it, otherwise fetch `branch` from
   the remote; check out `branch` at `head_commit`; apply `patch`; unpack
   `untracked`.
3. Run the environment recipe: the setup script, then the recorded installs
   in the order apt, npm, pip, steps. A failing step is reported as a
   `notice` and does not stop the restore.
4. Put back `notes.md` and the harness session, and start the harness
   resuming that session.
5. Report `restored` to the control plane with the manifest's `n`.

If step 1 or 2 fails the restore fails, the control plane tries once more in
a new VM, and then marks the thread `failed`.

## The restore test

The exit test for phase 3, and a regression test afterwards:

1. Run a turn that edits a repository and leaves uncommitted and untracked
   changes.
2. Let the thread go cold. Confirm the provider reports no sandbox for it.
3. Send a message asking what the agent was doing.
4. In the new VM, confirm: the branch, head commit, uncommitted diff and
   untracked files match; the harness receives the earlier conversation; the
   agent's notes are present; the project's tests run.
