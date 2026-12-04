# Spec: the daemon's capsule writer and restorer

Phase 3. One implementer. `crates/nanode-daemon` and `extensions/nanode`.
Read `p3-overview.md` first, then `docs/contracts/capsule.md` in full (it
is the design, step by step), `daemon-protocol.md` (Handshake:
`welcome.restore`; `restore.done`; `capsule.begin`, `capsule.commit`,
`capsule.write`; Secrets; Quotas), `harness-pi.md` (Launch: the session
directory and the `cwd` rewrite on restore; the `record_setup_step` tool),
and `docs/research/pi.md` on resuming a session.

## What

1. **Writer**, when capsule.md says ("Writing"): at the end of every turn,
   on `capsule.write`, and every 10 minutes of an open turn; one at a time,
   run to the end in the background, coalesced. Every step of "Steps" as
   written: per repository the head, base, the two work-in-progress
   commits made without touching the user's index or working tree, the
   three refs, the bundle (reused when the commits are unchanged), the
   untracked archive with the caps and the deny list and `omitted`; loose
   files; the session log to its last complete line with redaction; the
   notes; the environment recipe; `capsule.begin`, uploads to the signed
   URLs (streamed, retried), `capsule.commit`. Skipped when nothing
   changed. `status.dirty` reflects whether the workspace has changed
   since the last capsule. Git runs as the agent user, with the agent's
   configuration, and never through a shell.
2. **Restorer**, on `welcome.restore`: "Restoring" steps 1 to 6 and the
   unpacking rules as written; `restore.done` with `warnings`; the
   `files_not_restored` notice; the environment recipe in the background
   with per-step timeouts and `setup_step_failed` notices. The harness is
   started resuming the restored session, with the session header's `cwd`
   rewritten when the workspace path differs.
3. **Environment recipe**: `record_setup_step` (extension tool and socket
   method) appends to the recorded steps in `state.json`; `apt`,
   `npm_global` and `pip` lists come from comparing with the base image's
   lists (files the image provides under `/opt/nanode/base/`; absent on the
   local provider, where those lists are empty).
4. **Notes**: `notes.md` is created empty for a new thread, the `nanode`
   skill tells the agent to keep it current, and it is captured and
   restored.
5. **`hello.start`** is `fresh`, `resumed` or `restarted` as the contract
   defines them, and a daemon that reconnects after a machine pause
   carries on with the same `boot_id`.
6. **`shutdown`**: stop the harness cleanly, finish a capsule write in
   progress, exit.
7. **The image**: `images/sandbox/Dockerfile` writes the base lists under
   `/opt/nanode/base/` (apt, global npm, pip) as its last step, and
   `scripts/build-sandbox-image.sh` checks they are there. You need not
   build the image; the orchestrator does at the join.
8. **Carried from phase 1** (`docs/reports/phase-1.md`, Known gap 6): the
   warning a thread gets when the agent runs as root has its own notice
   code, added to `events.md`, `nanode-proto` and its fixtures. Drop the
   daemon's private copy of the push-approval details and use the
   `nanode-proto` type.

## How we will know it works

Tests with real git, the real Pi where a session is involved, an in-test
control plane and an in-test object server:

- **Round trip**, the heart of it: build a repository in each of these
  states, write a capsule, restore it into an empty directory, and compare
  `git status --porcelain=v2`, `git diff`, `git diff --cached`, file modes
  and bytes: staged changes; unstaged changes; both in one file; a binary
  file; a mode change; a deleted tracked file; a staged deletion; a
  rename; untracked files in nested directories; an ignored file (omitted,
  listed); a detached HEAD; a repository with no commits; no remote; a
  stopped merge with conflicts (`merge_state_dropped`); a submodule; a
  file over the per-file cap and a set over the total cap; a `.env` and a
  `*.pem` (omitted, `secret_file`, notice on restore); loose files outside
  any repository; two repositories.
- Writing a capsule changes nothing in the repository: index, working
  tree, HEAD, branches and stash are byte-for-byte as before, and
  `refs/nanode/*` are gone afterwards on both sides.
- An unchanged workspace yields the same commit ids and uploads nothing;
  one changed file uploads only what changed.
- Hostile archives on restore: absolute paths, `..`, a symlink followed by
  a write through it, device and FIFO entries, a blob whose checksum is
  wrong, a truncated blob: nothing is written outside the workspace,
  refused entries are in `warnings`, a bad blob gives `ok: false`.
- The session: after a restore into a different directory the real Pi
  resumes and the next model request contains the earlier conversation.
- Redaction: a known secret value in the session log is not in the
  capsule.
- A write in progress survives a new turn starting; two requests during a
  write become one more write; a failed upload leaves the previous capsule
  in force and is reported.
- Running as root with an agent user: the capsule's git commands and the
  restored files belong to the agent user.

`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`
and `cargo test -p nanode-daemon` pass; the extension type-checks.

## Must not

- Touch `crates/nanode-control`, `crates/nanode-fakes`. In `nanode-proto`
  touch only what item 8 needs.
- Read environment variables into a capsule, or capture the daemon's own
  token files, `run/`, or anything under `$NANODE_HOME` but the session
  log, the notes and the recorded steps.
- Run a restored repository's hooks, or any command taken from a manifest
  other than the recipe's steps, which run as the agent user.
