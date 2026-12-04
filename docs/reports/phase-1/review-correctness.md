# Phase 1 correctness review

Branch `phase-1-walking-skeleton`. Reviewed by reading only. Nothing was built or run.
The contracts in `docs/contracts/` are the reference. Where code and contract differ, the contract wins.

"Confirmed" means the faulty sequence was traced line by line in the code.
"Suspected" means it depends on timing or on outside behaviour (Pi, the provider) that was not checked.

## Findings

| # | Sev | Where | Finding | Status |
|---|-----|-------|---------|--------|
| 1 | high | `nanode-control/src/ops.rs:102-110`, `store/lifecycle.rs:486-501` | A late abort survives the turn it was meant for. It kills the next turn and fails the thread. | confirmed |
| 2 | high | `nanode-control/src/lifecycle.rs:362-370`, `store/lifecycle.rs:582-596` | A control-plane outage of more than about 120 s fails every active thread on restart. | confirmed |
| 3 | medium | `nanode-control/src/daemon_ws.rs:726-735` | When `turn.completed` is appended, its approvals are cancelled in a second transaction. If that fails, they are never cancelled. | confirmed |
| 4 | medium | `nanode-control/src/lifecycle.rs:158-164`, `:235-273` | A superseded wake leaks a sandbox. Its row is marked destroyed, but the machine keeps running. | confirmed |
| 5 | medium | `nanode-daemon/src/core.rs:618-636`, `:1116-1141` | A daemon crash loses the fate events of inputs it had already settled. Messages can stay pending forever with no turn. | confirmed |
| 6 | medium | `nanode-daemon/src/outbox.rs:66-79` | `rebase` drops `input.consumed` of a closed turn. `emit` keeps such events. Those inputs then have no fate. | confirmed |
| 7 | medium | `nanode-control/src/daemon_ws.rs:663-750` | A daemon event is appended without checking the connection's generation. A replaced or failed generation can still write. | suspected |
| 8 | medium | `nanode-control/src/lifecycle.rs:348-357` | `tick` runs wakes inline, one after another. One slow provider stalls turn limits and lost-daemon checks for every thread. | confirmed |
| 9 | medium | `nanode-daemon/src/core.rs:829-847` | Waiting inputs are prompted as soon as Pi answers the Abort command, before the aborted run settles. | suspected |
| 10 | low | `nanode-control/src/store/sandboxes.rs:128-146` | A pending session token is revoked when the next one is issued, even if it was never confirmed. | confirmed |
| 11 | low | `nanode-control/src/lifecycle.rs:386-391` | The 60 s abort clock runs while the daemon is disconnected. The daemon is declared lost before the 120 s rule. | confirmed |
| 12 | low | `nanode-daemon/src/items.rs:302-318` | `close_all` reports up to 64 KiB of output with `truncated:false`. That breaks the 32 KiB cap and gives a wrong `total_bytes`. | confirmed |
| 13 | low | `nanode-control/src/api.rs` (mark_read) | `POST …/read` on a deleting thread gives 404, not 409 `thread_deleting`. | confirmed |
| 14 | low | `nanode-control/src/api.rs` (TimeoutLayer) | A request timeout returns 503 with an empty body, not the error shape. | confirmed |
| 15 | low | `nanode-proto/src/client/http.rs` | A negative `limit` gives 400 instead of a clamp. A negative setting gives `invalid_request` instead of `setting_out_of_range`. | confirmed |
| 16 | low | `nanode-control/src/store/settings.rs:39-53`, `:93-124` | Any `PATCH /v1/settings` pins `default_model` to the server's current default. | confirmed |
| 17 | low | `nanode-control/src/store/threads.rs:174-187` | `POST /v1/threads` with a reused `client_msg_id` creates the thread without its first message and reports success. | confirmed |
| 18 | low | `nanode-control/src/daemon_ws.rs:135-140` | `admit` checks state before generation. An old daemon of a failed thread gets 4403 and keeps retrying, not 4410. | confirmed |
| 19 | low | `nanode-control/src/daemon_ws.rs` (pr_open) | `pr.open` calls GitHub before storing the result. A crash between the two opens a second pull request on retry. | confirmed |
| 20 | low | `nanode-daemon/src/harness.rs` | Pi runs in its own process group. A SIGKILL of the daemon leaves Pi running. | confirmed |
| 21 | low | `nanode-daemon/src/outbox.rs` | The outbox has no size limit. Past 10,000 events it only triggers an abort and keeps growing. | confirmed |
| 22 | low | `nanode-control/src/hub.rs:493-523` | After a thread hub is pruned, `subscribe_finish` can send `caught_up` before the last event is published. The snapshot can miss an open item. | suspected |
| 23 | low | `supabase/migrations/20261203000000_initial_schema.sql` | `user_id` on eight tables has no foreign key to `auth.users`. | confirmed |

Count: 2 high, 7 medium, 14 low.

## Details

### 1. A late abort kills the next turn (high, confirmed)

`ops::abort` reads the thread and sees open turn X. `send_abort` then calls `set_pending_abort`. That UPDATE has no condition on the open turn. It runs outside the per-thread lock.

Sequence:
1. A user abort (or the tick's no-events abort) reads the thread. Turn X is open.
2. The daemon's `turn.completed` for X commits. The append clears `pending_abort` and `abort_requested_at` (`store/events.rs:85-100`).
3. `set_pending_abort` runs. Both fields are set again, with no turn open.
4. A new input starts turn Y. `turn.started` does not clear the two fields.
5. Within 10 s of the 60 s mark, `check_turn_limits` sees `abort_requested_at` set on an open turn. It calls `daemon_lost` (`lifecycle.rs:386-391`). In phase 1 the thread fails and its sandbox is destroyed.
6. A reconnect before that delivers the stale abort to turn Y in `welcome` (`daemon_ws.rs:444-447`).

This breaks guarantee 5. A turn ends for a reason the user never gave.

Smallest fix: run the abort inside `core.commit` for the thread. Add `AND open_turn_id = $3` to the UPDATE, with the turn that was read. Also clear both fields when `turn.started` is appended.

### 2. A restart fails every active thread (high, confirmed)

`spawn_background` uses `tokio::time::interval`. Its first tick fires at once. After a restart the hub has no daemon links. `unseen_active` compares `COALESCE(last_seen_at, state_since)` with `now() - 120s`. `last_seen_at` is only written every few seconds and on disconnect, so it is as old as the outage.

Sequence: the control plane is down for 3 minutes. It starts, and the first tick runs before any daemon reconnects. Every `active` thread is "unseen", so `daemon_lost` runs for each one. The open turn is closed with `daemon_lost`, the thread fails, and the sandbox is destroyed. The same happens with turn limits after a 15 minute outage: `last_daemon_output_at` is old, so every open turn is aborted at once.

Smallest fix: measure absence from `max(last_seen_at, process start)`. Or skip steps 2 and 3 of the tick until `daemon_lost_after` has passed since start.

### 3. Approval cancel is not atomic with `turn.completed` (medium, confirmed)

`on_event` appends `turn.completed` in one transaction. It then calls `cancel_turn_approvals` in a second one (`daemon_ws.rs:726-735`).

Sequence: the append commits. The cancel fails (pool timeout, or the process stops). The closure returns an error, so nothing is published or acked. The daemon resends the event. `append_daemon` sees the same `n` and returns `Resent`. The cancel never runs again. The approval stays pending for an ended turn. The user can approve it later. For a push approval this lets a push go through outside any turn.

`close_turn` already does this cancel in its own transaction (`store/lifecycle.rs:398-460`), so the daemon path is the odd one out.

Smallest fix: cancel the turn's approvals inside the append transaction when the type is `turn.completed`. Or run the cancel on the `Resent` path as well.

### 4. A superseded wake leaks a sandbox (medium, confirmed)

Sequence:
1. Wake attempt A writes the sandbox row and calls the provider's create. The call is slow.
2. The deadline passes. `redrive` starts attempt B. B's `destroy_sandboxes` finds A's row with an empty `provider_ref`. It lists by label, finds nothing yet, and still marks the row destroyed (`lifecycle.rs:235-273`).
3. A's create returns a running machine. `attempt` sees that it was superseded and returns `Superseded` (`lifecycle.rs:158-164`). It does not destroy what it just created.

The machine keeps running and is billed. No row points at it.

Smallest fix: on `Superseded`, destroy the machine that was just created. Do not mark a row destroyed when `provider_ref` is empty and the label search found nothing.

### 5. A daemon crash loses input fates (medium, confirmed)

The daemon writes the input mark to `state.json` before it emits the matching event (`core.rs:618-636`, `:1116-1141`). The outbox is only in memory.

Sequence: the daemon receives input 7 and settles the mark at 7. It queues `turn.started` and `input.consumed`. It is killed before they reach the control plane. The new boot reads mark 7 and reports `last_input_seq: 7`. The control plane never sends input 7 again. No turn was opened, so the new boot closes nothing and no recovery trigger is owed. Input 7 has no fate event. On the client the message stays pending with no turn.

This breaks guarantee 12 and the rule that every input gets exactly one fate.

Smallest fix: write the fate of each settled input to `state.json` with the mark. After restart, emit the fates the control plane has not acked. Or settle the mark only after the fate event is acked.

### 6. `rebase` drops `input.consumed` of a closed turn (medium, confirmed)

`emit` (`core.rs:566-573`) keeps `input.consumed` of a closed turn and strips its `turn_id`. `rebase` (`outbox.rs:66-79`) drops every unacked event with that `turn_id`, `input.consumed` included.

Sequence: during a disconnect, the daemon consumes input 9 into turn T. It reconnects with a new boot, or the control plane has closed T. `welcome` names T as closed. `rebase` drops the `input.consumed` for 9. The mark is past 9, so it is never sent again. Input 9 has no fate.

The two contracts disagree here. `daemon-protocol.md` says drop every unacked event of the closed turn. The fate rule in `events.md` needs the input event kept. The fate rule should win.

Smallest fix: in `rebase`, keep `InputConsumed` and `InputCancelled` of the closed turn with `turn_id` cleared, as `emit` does.

### 7. Events from a replaced generation can still be appended (medium, suspected)

`on_event` does not recheck that the connection's generation is still the thread's generation. The commit closure only runs the allowlist and the `n` check.

Sequence: `fail` closes the open turn, bumps the generation and sends Close to the link (`lifecycle.rs:298-332`). Before the connection task handles Close, it reads one more frame, a `turn.started` for a new turn. No turn is open, so the allowlist accepts it. The failed thread now has an open turn. `daemon_lost` does nothing on a failed thread, so the turn never closes.

Smallest fix: in the commit closure, read the thread under the lock and return Close when `thread.generation != self.generation` or the state is not `waking` or `active`.

### 8. `tick` waits on each wake in turn (medium, confirmed)

Step 1 of the tick awaits `wake` for each thread (`lifecycle.rs:348-357`). A wake calls the provider and retries with backoff, up to about 31 s per thread. Steps 2, 3 and 6 wait behind it. With three slow wakes, turn limits and lost-daemon checks are a minute and a half late for every thread. Re-drives of overdue wakes are also late.

Smallest fix: use `wake_soon` (spawn) in step 1, as the API path does.

### 9. Prompts can be sent into a run that is still aborting (medium, suspected)

After Pi answers the Abort command, `pump` sends waiting inputs right away (`core.rs:829-847`). Pi may not have emitted `agent_end` yet. If Pi treats a prompt sent during that window as a steer or follow-up of the aborted run, the input is swallowed or ends `aborted`. This was not checked against Pi's behaviour.

Smallest fix: hold waiting prompts until `agent_settled` after an abort.

### 10. A pending session token is revoked too early (low, confirmed)

The daemon connects with pending token B. `welcome` issues C, and `session_issued` overwrites the pending slot. B is now neither current nor pending (`sandboxes.rs:128-146`). If the daemon crashes before it saves C, it reconnects with B and is refused as an unknown token. That path treats the token as revoked: it bumps the generation and fails the thread. The contract says the token used to connect stays valid until the next one is confirmed.

Smallest fix: keep the token used to connect valid until a status confirms the new one.

### 11. The abort clock runs while the daemon is away (low, confirmed)

`abort_requested_at` is set when an abort is stored, even if no daemon is connected. `check_turn_limits` calls `daemon_lost` once 60 s pass. A daemon away for 70 s with an abort pending is declared lost, though the lost rule is 120 s.

Smallest fix: start the 60 s clock when the abort is delivered (now or in `welcome`).

### 12. `close_all` breaks the output cap (low, confirmed)

When the daemon closes open tool items (`items.rs:302-318`), it sets `output` to the whole window. The window can hold 64 KiB. It sends `truncated:false` and `total_bytes` equal to the window length. The contract caps output at 32 KiB and wants the real total.

Smallest fix: build the closing output the same way as the normal completion path.

### 13 to 21. Smaller API, store and daemon points (low, confirmed)

- 13: `mark_read` uses `visible_thread`, which hides deleting threads. The contract asks for 409 `thread_deleting`. Use `writable_thread`.
- 14: `TimeoutLayer::with_status_code(503)` sends an empty body. Map the timeout to the `{error:{code:"unavailable"}}` shape.
- 15: `EventsQuery.limit` is `Option<u32>` and the settings patch uses unsigned fields. Serde rejects negatives with 400 `invalid_request`. Parse as signed, then clamp `limit` and answer `setting_out_of_range` for settings.
- 16: `patch_settings` reads settings with `to_api`, which fills a null `default_model` with the server default. `put_settings` then stores it. Keep null unless the patch names a model.
- 17: `create_thread` with a used `client_msg_id` inserts the thread but skips the message. The client gets 201 and an empty thread. Return the existing thread, or 409.
- 18: `admit` answers 4403 for a non-running thread before it checks the generation. An old daemon of a failed thread reconnects forever. Check the generation first and answer 4410.
- 19: `pr_open` calls GitHub, then stores the result under the request key. A crash between them opens a second pull request on retry. Look up an open pull request for the branch before creating one.
- 20: `process_group(0)` puts Pi in its own group, so a SIGKILL of the daemon leaves Pi running. On restart a second Pi starts. Set a parent-death signal, or kill the old group on start.
- 21: `is_full` only triggers the abort. Events keep growing past the limit. Cap the outbox and stop reading Pi when full.

### 22. Caught-up before the last publish (low, suspected)

`subscribe_finish` uses `thread.last_seq.unwrap_or(last_sent)` (`hub.rs:493-523`). When the thread's hub was pruned and recreated, `last_seq` is unset. A commit can be in the database but not yet published. The subscriber gets `caught_up` with a snapshot that misses the item it starts. It does get the event itself later, so no event is lost.

Smallest fix: on a fresh thread hub, set `last_seq` from the thread row before `subscribe_begin` returns.

### 23. Missing foreign keys to `auth.users` (low, confirmed)

See the schema section.

## Part 1: event delivery guarantees

| G | Kept? | Where |
|---|-------|-------|
| 1 (per-thread seq, gap-free) | kept | `store/events.rs:85-100`. `UPDATE threads SET last_seq = last_seq + 1 … RETURNING` in the append transaction locks the row. |
| 2 (fan-out in seq order) | kept | `core.rs:218-234`. A per-thread mutex is held across the transaction and the publish. |
| 5 (every turn ends once, with a reason) | broken | Finding 1 ends a turn with no user reason. Finding 7 can leave a turn open on a failed thread. The atomic `close_turn` (`store/lifecycle.rs:398-460`) and the new-boot close in `welcome` (`daemon_ws.rs:397-478`) are correct. |
| 7 (subscribe misses nothing) | kept | `client_ws.rs:314-348` with `hub.rs` `subscribe_begin` and `subscribe_finish`. Live events are buffered while the replay runs. Tested. |
| 8 (no duplicates on subscribe) | kept | Same lines. The buffer drops events at or below the last replayed seq. |
| 9 (deltas only after their item started) | kept | `hub.rs` delta gate, flushed before `item.completed`, sent only to Live subscribers. |
| 10 (text from deltas equals the final text) | kept | `HeldText::apply`, `hub.rs:173-211`. |
| 11 (daemon `n` taken once, in order) | kept | `store/events.rs:99` (`acked_event_n = $5 - 1` in SQL) and `daemon_ws.rs:668-679`. |
| 13 (ack only after commit) | kept | `on_event` acks only after `core.commit` returns Ok. |
| 14 (message idempotent by client_msg_id) | kept | `client_messages` primary key with `ON CONFLICT`, `store/threads.rs:76-103`, `:193-239`. Thread create is the exception (finding 17). |

Also traced: guarantee 6 is broken by finding 2, and guarantee 12 by findings 5 and 6. Those are owned partly by the daemon.

## Part 2: lifecycle

Kept:
- Two simultaneous wakes make one sandbox. The per-user advisory lock and `FOR UPDATE` in `begin_wake` (`store/lifecycle.rs:158-258`) do this.
- The generation and the sandbox row are written before the provider is called.
- A crash in the middle of a wake is recovered by the `waking` deadline and `redrive`.
- State moves are compare-and-swap on the old state.
- The user cap counts `waking` and `active`, and waiting threads are woken oldest first.

Broken: findings 1, 2, 4, 7, 8 and 11.

## Part 3: daemon

Kept:
- The input mark is written atomically (`state.rs`).
- Events are renumbered from `acked + 1` on `welcome`.
- Inputs at or below the mark are ignored.
- A crash of Pi fails the turn and restarts Pi. Restarts stop after three crashes.
- An open approval does not keep an aborted run alive.

Broken: findings 5, 6, 9, 12, 20 and 21.

Offsets count `char`s. That matches the contract's "characters" for Rust and JavaScript. Swift's `String.count` counts grapheme clusters, so the iOS client must count Unicode scalars. The contract should say so.

## Part 4: API, route by route

| Route | Result |
|-------|--------|
| `GET /v1/threads` | matches. |
| `POST /v1/threads` | matches, except finding 17. |
| `GET /v1/threads/{id}` | matches. Another user's thread gives 404 `thread_not_found`. |
| `PATCH /v1/threads/{id}` | matches. `rev` is bumped. |
| `DELETE /v1/threads/{id}` | matches. |
| `POST /v1/threads/{id}/messages` | matches. It is idempotent by `client_msg_id` and wakes only from `cold` or `failed`. |
| `POST /v1/threads/{id}/abort` | answers correctly. The race is finding 1. |
| `POST /v1/threads/{id}/read` | finding 13. |
| `GET /v1/threads/{id}/events` | finding 15 (negative `limit`). The paging itself matches. |
| `POST /v1/approvals/{id}` | matches. A bad id gives `approval_not_found`. |
| `GET /v1/settings` | matches. |
| `PATCH /v1/settings` | findings 15 and 16. |
| unknown route or method | 404 `not_found`, in the error shape. |
| any route on timeout | finding 14. |
| database failure | 503 `unavailable`, in the error shape. |

## Part 5: schema against data-model.md

All 16 tables of the data model are present. RLS is on everywhere. The select policies and grants match the data model. The `threads` table has four extra columns the code needs: `last_input_seq`, `abort_requested_at`, `recovery_turn_id` and `wake_attempts`. The data model should list them.

Missing:
- A foreign key from `user_id` to `auth.users(id)` on `events`, `approvals`, `artifacts`, `usage_ledger`, `devices`, `user_secrets`, `github_installations` and `client_messages`. The data model says `user_id` refers to `auth.users`. Adding them later does not need a breaking migration: `ADD CONSTRAINT … NOT VALID`, then `VALIDATE CONSTRAINT`. This only works if no orphan rows exist by then. Today nothing deletes a user except the cascade on `threads` and `user_settings`, so `devices`, `user_secrets` and `github_installations` rows can become orphans. Adding these keys before real users arrive is cheaper.
- `on delete` behaviour for these keys is not stated. `usage_ledger` should probably keep spend (set null or no cascade). That choice is easier to make now.

Nothing found would force a breaking migration later.

## Part 6: what the tests do not test

### p1-control-core.md

| Item | Test |
|------|------|
| HTTP routes and error shapes | `client.rs::http_api_basics` |
| Messages idempotent by `client_msg_id` | `client.rs::messages_are_idempotent_by_client_msg_id` |
| Another user's thread does not exist | `client.rs::another_users_thread_does_not_exist` |
| Subscribe during appends misses nothing | `client.rs::subscribing_during_appends_misses_nothing` |
| More than 2000 missing gives resync | `client.rs::more_than_2000_missing_events_get_resync` |
| Deltas gated, caught_up carries text | `client.rs::deltas_are_gated_and_caught_up_carries_the_text` |
| Client close codes | `client.rs::client_socket_close_codes_and_ops` (4408 slow client: none) |
| Thread patches reach every socket | `client.rs::thread_patches_reach_every_socket_of_the_user` |
| Shutdown closes with 1012 | `client.rs::shutdown_closes_client_sockets_with_1012` |
| Boot token single use | `daemon.rs::boot_token_is_single_use` |
| Refused while not running | `daemon.rs::tokens_are_refused_while_the_thread_is_not_running` |
| Older generation refused | `daemon.rs::a_token_of_an_older_generation_is_refused` |
| Session token rotation and revoke | `daemon.rs::session_token_rotates_and_a_revoked_one_bumps_the_generation` |
| Newer connection replaces older | `daemon.rs::a_newer_connection_replaces_the_older` |
| Inputs above the mark delivered once | `daemon.rs::inputs_above_the_mark_are_delivered_once_per_connection` |
| Resent event not duplicated or reordered | `daemon.rs::a_resent_event_is_neither_duplicated_nor_reordered` |
| Write allowlist closes with 4400 | `daemon.rs::the_write_allowlist_closes_with_4400` |
| New boot closes the open turn | `daemon.rs::a_new_boot_id_closes_the_open_turn` |
| turn.completed usage from the ledger | `daemon.rs::turn_completed_carries_usage_from_the_ledger` |
| Abort now or in next welcome | `daemon.rs::an_abort_reaches_the_daemon_now_or_in_the_next_welcome` |
| pr.open idempotent by key | `daemon.rs::pr_open_with_one_key_opens_one_pull_request` |
| Approvals round trip | `daemon.rs::approvals_go_from_daemon_to_user_and_back` |
| Cold wake to active | `lifecycle.rs::a_message_wakes_a_cold_thread_and_the_daemon_makes_it_active` |
| Simultaneous wakes, one sandbox | `lifecycle.rs::simultaneous_wakes_make_one_sandbox` |
| Transient provider failure retried | `lifecycle.rs::a_transient_provider_failure_is_retried` |
| Wake without daemon ends failed | `lifecycle.rs::a_wake_that_never_gets_a_daemon_ends_failed_with_sandboxes_destroyed` |
| Fatal provider error | `lifecycle.rs::a_fatal_provider_error_fails_the_thread` |
| No capacity, tick wakes later | `lifecycle.rs::no_capacity_leaves_the_thread_waiting_and_the_tick_wakes_it` |
| User cap | `lifecycle.rs::the_user_cap_makes_threads_wait_for_a_slot` |
| Daemon gone too long | `lifecycle.rs::a_daemon_gone_for_too_long_closes_the_turn_and_fails_the_thread` |
| Turn limits | `lifecycle.rs::turn_limits_abort_then_declare_the_daemon_lost` |
| Event-rate quota (4429) | none |
| Control plane restart with daemons active | none (finding 2) |

### p1-daemon.md

| Item | Test |
|------|------|
| Prompt streams a text item, harness usage | `pi.rs::a_prompt_streams_a_text_item_and_completes_with_harness_usage` |
| Bash call as a tool item | `pi.rs::a_bash_call_becomes_a_tool_item_with_suffix_deltas_and_an_exit_code` |
| Queue, steer, new turn after idle | `pi.rs::queue_and_steer_join_the_running_turn_and_an_input_after_idle_starts_a_new_one` |
| Slash text is not a command | `pi.rs::a_text_starting_with_a_slash_reaches_the_model_and_is_not_a_command` |
| Abort cancels queued inputs | `pi.rs::abort_cancels_queued_inputs_ends_the_turn_aborted_and_cancels_late_inputs` |
| Approval asked and decided | `pi.rs::an_approval_is_asked_for_and_its_decision_reaches_the_tool` |
| Open approval does not keep aborted run | `pi.rs::an_open_approval_does_not_keep_an_aborted_run_alive` |
| Unacked events resent with same n | `pi.rs::after_a_reconnect_unacknowledged_events_come_again_with_the_same_n` |
| Closed turn dropped, repair deltas | `pi.rs::a_closed_turn_is_dropped_and_repair_deltas_follow_welcome` (does not cover `input.consumed`, finding 6) |
| Pi crash and restart limit | `pi.rs::killing_pi_fails_the_turn_restarts_it_and_three_crashes_stop_the_restarts` |
| Clone through the git proxy | `pi.rs::the_repository_is_cloned_through_the_git_proxy_with_the_credential_helper` |
| Open pull request | `pi.rs::open_pull_request_reaches_the_control_plane_and_returns_its_url` |
| Push to default branch needs approval | `pi.rs::a_push_to_the_default_branch_is_blocked_until_approved` |
| No token in daemon or Pi env | `pi.rs::no_token_reaches_the_daemons_or_pis_environment_and_pi_holds_only_the_dummy_key` |
| Input mark survives SIGKILL "between any two events" | `pi.rs::the_input_mark_survives_sigkill_of_the_daemon`. It kills at one point only. Finding 5 is not caught. |
| Runs as the agent user | `pi.rs::pi_and_its_tools_run_as_the_agent_user` |
| Failed model call fails the turn | `pi.rs::a_failed_model_call_fails_the_turn_with_the_code_of_its_status` |
| Proxy token and 401 retry | `forwarder.rs` unit tests |
| 90 s offline abort | none |
| Outbox full abort | none |
| Session token refresh timer | none |
| Pi left running after daemon SIGKILL | none (finding 20) |

None of findings 1, 3, 4, 7, 8 or 9 has a test. Each is a race, and the tests run only the happy order.

## Not reviewed

- The model proxy, the git proxy and JWT verification in `auth.rs`. They are outside the scope given. The security review covers them.
- Running the tests or confirming any race by running code. The checkout is shared with another build, and building was not allowed. Every finding comes from reading.
- Pi's behaviour for a prompt sent during an abort (finding 9). The Pi source is not in this repository.
