# 0014 Eight holes found while revising the contracts

Status: provisional. Decided by the orchestrator, phase 0.

Applying decision 0013 to the contracts turned up eight cases the documents
did not answer. Each is settled here with the smallest rule that closes it.

| # | Hole | Rule |
|---|---|---|
| 1 | `message.user` carried a `message_id` nothing defined | Removed. A message is identified by the `seq` of its event; `client_msg_id` is the sender's handle. |
| 2 | A daemon that died between `welcome` and saving its new session token would reconnect with a revoked token and look like a cloned VM | The token used to connect is revoked when the daemon's first `status` confirms the save, not at `welcome`. |
| 3 | An index with unmerged entries has no tree, so no capsule could be written during a conflicted merge | The staged tree falls back to the working-tree tree; the repository carries the warning `merge_state_dropped`. Files keep their conflict markers; the in-progress merge is not carried. |
| 4 | A repository with no commits has no `head_commit` | `head_commit` is optional; the wip commit is parentless and a restore leaves the branch unborn. |
| 5 | `Capabilities.max_run` had no behaviour in the control plane | Logged at startup only. No provider reports a cap; a machine its vendor stops is a lost daemon. Revisit when a provider with a cap is added. |
| 6 | If GitHub garbage-collects `base_commit` after a force-push of the base branch, the bundle's prerequisite cannot be fetched and the restore fails | Accepted for now. GitHub serves unreachable commits by id for a long time, and the failure is loud (`restore.done` with `ok: false`, the thread goes `failed`). A complete bundle on demand is listed for later. |
| 7 | The 15-minute no-event abort would stop a long, silent tool call | A `status` whose `last_activity_at` moved counts as activity, and the daemon moves it at least once a minute while a tool's process is alive. A hung model call is still caught; a tool that never returns is bounded by `max_turn_secs`. |
| 8 | An abort cancelled only inputs already inside the harness; one accepted before the abort but delivered after it would start a new turn | `abort` carries `through_input_seq`. Inputs at or below it are cancelled whenever they reach the daemon; inputs above it are new work. |

## Left for later

- A capsule whose bundle has no prerequisite (complete history), written when
  the base commit is no longer reachable from the remote's base branch.
