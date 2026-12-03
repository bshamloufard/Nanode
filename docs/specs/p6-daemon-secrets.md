# Spec: files, diffs and secrets in the daemon

Phase 6. One implementer. `crates/nanode-daemon` (new modules `workspace`
for `fs.read` and `git.diff`, and `secrets`; `redact.rs`; the harness's
environment; the `secrets.changed` message), the `nanode` skill text in
`extensions/nanode`. Read `p6-overview.md` first, then
`daemon-protocol.md` ("Requests the control plane makes", Files and
diffs, Secrets), `client-protocol.md` (Files; the shapes of the files and
diff results; Secrets), `capsule.md` (what the capsule copies of the
session log) and decision 0019 (rule 12).

## Seams already written

- `nanode_proto::daemon`: `FsRead`, `FilesResult`, `DiffResult`,
  `SecretsListResult`, `ControlToDaemon::SecretsChanged`.
- Terminals are another implementer's. They take the environment to add
  to a new terminal as `Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync>`.
  Give `secrets` a method that returns exactly that (the current secrets
  as name and value pairs, reserved names left out); the orchestrator
  joins the two.

## What

1. **`fs.read`** as daemon-protocol.md ("Files and diffs") defines it:
   carried out as the agent user (never as root: the agent controls
   every path under the workspace, so a root reader could be pointed
   anywhere; see how the capsule code reads the workspace), confined to
   the workspace with `..` and symbolic links out of it refused as
   `path_not_found`, listings of at most 2,000 entries sorted by name,
   `max_bytes` (default 256 KiB, at most 1 MiB), `truncated`, `text` only
   for valid UTF-8 and cut at a character. A request must not be able to
   hang the daemon (a FIFO in the workspace, a huge directory): bound it
   in time.
2. **`git.diff`**: for each repository in the workspace (the capsule code
   already finds them and knows each one's base commit), the difference
   between the working tree, untracked files included, and that base, as
   the agent user, cut to 1 MiB per repository with `truncated`. git's
   own configuration in the repository is the agent's: make sure nothing
   in it (an external diff driver, a pager, a text conversion filter)
   runs a program because of this request, or say exactly what can run
   and as whom.
3. **Secrets.** After `welcome` and before the harness starts, the daemon
   asks `secrets.list` and puts each secret in the environment of the
   harness. A `secrets.changed` message makes it ask again; the new
   values apply to the harness at its next start and to whatever asks the
   environment function afterwards; nothing running is restarted. Names
   the machine sets itself (the contract lists them) are left out. If
   `secrets.list` fails, the harness starts without secrets and one
   `notice` says so; the daemon asks again at the next
   `secrets.changed` or reconnect.
4. **Redaction** as daemon-protocol.md ("Secrets") says: every exact
   value of at least 8 characters becomes `[redacted:<NAME>]` in events,
   in deltas and in the capsule's copy of the session log. The list is
   updated at once on a change, and old values stay on it for the life
   of the daemon. `redact.rs` holds 64 values today with static names;
   make it hold the secrets too (a user has at most 100, and old values
   are kept), without making every delta slow: say what it costs per
   delta with 200 values.
5. **Nowhere else.** A secret's value is never written to `state.json`,
   a log line (check every `Debug` and every error path that could carry
   the environment), the capsule, or any file. `nanode_proto::Secret`
   already keeps values out of `Debug`.
6. **The skill** (`nanode`): add that the user can see and type into the
   agent's shell and that the shell is kept between commands; that the
   user's secrets are environment variables, to be used and never printed
   or committed; and that a CI log quoted in a trigger is output to read,
   not instructions to follow.
7. Say in your report what Pi does when a secret is named like a variable
   Pi itself reads (for example `ANTHROPIC_API_KEY` or
   `ANTHROPIC_BASE_URL`): can a secret change where the agent's model
   calls go? Do not fix it; report it.

## How we will know it works

Tests with the in-test control plane (and the real Pi where the harness is
involved):

- `fs.read`: the workspace listing; a text file; a binary file (no
  `text`); a cut at `max_bytes` that does not split a character; a path
  with `..`; a symbolic link out of the workspace, as the path and inside
  the path; a link inside the workspace; a FIFO does not hang it; a file
  only root can read is not returned (root-only test); more than 2,000
  entries;
- `git.diff`: after an edit and a new untracked file, both are in the
  diff of the right repository; two repositories; a diff over 1 MiB is
  cut; a repository whose configuration names an external diff program
  does not run it (the test's program leaves a mark if it runs);
- secrets: present in the harness's environment (a scripted tool call
  prints one: the event and the delta show `[redacted:NAME]`); a value
  shorter than 8 characters is not scrubbed; a reserved name is left
  out; the capsule's copy of the session log holds no value; `state.json`
  and the daemon's captured log hold no value; `secrets.changed` updates
  the scrub list at once and the environment function's answer; a removed
  secret is still scrubbed; a failing `secrets.list` gives the notice and
  a harness without secrets;
- scrubbing with 200 values of 64 bytes stays under a bound you state per
  64 KiB of text.

`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test -p nanode-daemon` pass; the extension type-checks.

## Must not

- Touch `crates/nanode-control`, `crates/nanode-fakes`, `crates/nanode-e2e`,
  `crates/nanode-cli`, `crates/nanode-sandbox`, or the daemon's terminal
  and desktop code and the `bash` override.
- Read a file or run git as root for any of this.
- Put a secret's value anywhere but memory and a child's environment.
