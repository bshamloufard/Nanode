# Client protocol

How a client (the iOS app, or the `nanode` command-line client that stands in
for it) talks to the control plane. The client talks to nothing else: never
to a sandbox, never to a model provider. The one exception is the live view
of the desktop, which the client opens at a URL the control plane hands out
and the sandbox vendor serves.

There are two surfaces: a small JSON API over HTTPS for things that are asked
once, and one WebSocket for everything live.

## Authentication

The client signs in with Supabase Auth and holds a Supabase session (an access
token that is a JWT, and a refresh token). Every HTTP request carries
`Authorization: Bearer <access token>`.

The control plane verifies the JWT signature against the project's JWKS (or
the legacy shared secret when one is configured), checks `exp`, `iss` and
`aud = authenticated`, and takes the user from `sub`. It never sees the
refresh token.

A valid token is not enough to use the service: the operator lists who
may (`NANODE_ALLOWED_USERS`: emails, compared without regard to case
against the token's `email`, or user ids, compared against `sub`; `*`
means anyone who can sign in). A user who is not listed gets 403
`not_allowed` on every route and close code 4403 on a WebSocket, and
nothing is stored for them. A token for an anonymous sign-in
(`is_anonymous`) is never allowed, also not by `*`. An email in the list
is as good as the sign-in provider's proof of it: where the project lets
people sign up without confirming their email, a listed email that has
not signed up yet can be taken by someone else, so an operator who allows
that lists user ids instead.

Errors use one shape everywhere:

```json
{ "error": { "code": "thread_not_found", "message": "No such thread." } }
```

`code` is stable and machine-readable; `message` is for people. Every code
and its HTTP status is in [Codes](#codes). A thread, approval or artifact
that belongs to another user is answered exactly as one that does not exist
(404), so a client cannot learn that it exists.

## Devices

Each client install generates a `device_id` (a UUID) once and keeps it. The
device names itself on the WebSocket and, if it can receive pushes,
registers its APNs token under that id. The command-line client has a
`device_id` too and never registers a token. A user has at most 10 devices
with a token, and a device registers with the bundle id of one of the apps
the service sends pushes to (both in `PUT /v1/devices/{device_id}`).

## HTTP API

All paths are under `/v1`. Bodies are JSON. The **Repeat** column says what
happens when the same call is made again, for example after a lost response.

**Request limit.** A user's requests to the HTTP API are limited as a
whole: 20 a second on average, with bursts of up to 200. One more is 429
`rate_limited` with `Retry-After` in whole seconds; nothing was done, so
the same call can be made again after that long. The WebSocket upgrade
counts as one request, and so does each JSON message a client sends on
an open socket: one over the limit is answered with an `error` op,
`rate_limited`, and is not done. Binary frames (terminal input) are not
counted; they have their own size limits.

Requests that carry no valid token (a wrong or expired one, and the
GitHub callback page) are limited by the address they come from instead,
at 5 a second with bursts of 50. The address is the peer's, or, when the
service is told how many proxies stand in front of it
(`NANODE_TRUSTED_PROXY_HOPS`), the one that many places from the end of
`X-Forwarded-For`; an IPv6 address counts as its /64.

Not limited this way: `GET /healthz`; GitHub's webhook (it has its
signature and its size cap); the cron routes (their secret); and what a
thread's machine calls (the daemon's socket, the model proxy, the git
proxy), which carry Nanode's own tokens, belong to one thread and are
metered there. The narrower limits named with their routes (live views,
desktop keepalives, `install-url`) apply as well. The limits are kept in memory by each
running copy of the service and start again when it restarts.

### Threads

| Method and path | Body or query | Returns | Repeat |
|---|---|---|---|
| `POST /v1/threads` | `id` (a UUID the client chooses), `title?` (when absent the server takes the start of the first message, else `New thread`), `repo?` (`{provider: "github", owner, name, base_branch?}`; `base_branch` must be a branch name by git's rules, else 400 `invalid_request`; when it is absent the control plane fills in the repository's default branch), `model?`, `effort?` (one of the model's `efforts` from `GET /v1/models`, else 400 `invalid_request`; absent leaves the model's default), `message?` (`{client_msg_id, text, mode?}`), `parent_thread_id?` (the thread this one is started from: one of the user's threads, else 404 `thread_not_found`, that has no parent itself and was not started by an agent, else 400 `invalid_request`) | `Thread`, 201 when created | Same `id` from the same user: 200 with the existing `Thread`; the body is ignored and the message is not sent again. An `id` another user holds: 409 `thread_id_taken`. A `message.client_msg_id` the user already used in another thread: 400 `invalid_request`, and nothing is created. |
| `GET /v1/threads` | query `include_archived?` (default false) | `{threads: [Thread]}`, by `last_activity_at`, newest first | Safe |
| `GET /v1/threads/{id}` | | `Thread` | Safe |
| `PATCH /v1/threads/{id}` | `title?`, `archived?`, `model?` (an `id` from `GET /v1/models`, else 400 `unknown_model`), `effort?` (one of that model's `efforts`, else 400 `invalid_request`) | `Thread` | Sets values; repeating has no further effect |
| `DELETE /v1/threads/{id}` | | 202. The thread enters `deleting`; its sandboxes, capsules, artifacts and events are removed in the background, then the thread itself. | 202 while `deleting`; 404 once it is gone |
| `PUT /v1/threads/{id}/read` | `seq` | 204. Sets `last_read_seq` to the larger of its current value and `seq`, capped at `last_seq`. | Never moves backwards, so repeats are harmless |
| `GET /v1/threads/{id}/events` | query `after_seq` or `before_seq` (not both; default `after_seq=0`), `limit` (default 500; a value outside 1 to 2000 is clamped into that range, not refused) | `{events: [Event], last_seq}` | Safe |
| `POST /v1/threads/{id}/messages` | `client_msg_id`, `text`, `mode?` (`queue` or `steer`, default `queue`) | `{seq}`, 202 | Same `client_msg_id` from the same user: 202 with the original `seq`; nothing is appended |
| `POST /v1/threads/{id}/abort` | | 202. Aborts the open turn, if any; the turn ends with `status: aborted`, `aborted_by: user`. | Aborting with no open turn does nothing and still answers 202 |
| `POST /v1/threads/{id}/pause` | | 202. Pauses an `active` thread's machine now, as being idle would (see Pausing now below) | 202 while `pausing`, `warm`, `archiving`, `cold` or `failed`: nothing to do |
| `POST /v1/threads/{id}/wake` | | 202. Starts a `warm` or `cold` thread's machine as a message would, without one (see Waking without a message below) | 202 while it runs or starts: nothing to do |
| `POST /v1/threads/{id}/approvals/{approval_id}` | `decision` (`approved`, `denied`) | 204 | The same decision again: 204. A different decision, or any decision on an approval resolved otherwise: 409 `approval_already_resolved`. |
| `GET /v1/threads/{id}/artifacts/{artifact_id}/url` | | `{url, expires_at}`; the URL is signed and good for five minutes. It answers with the artifact's media type and as an attachment (see Artifacts below) | Each call signs a new URL |
| `GET /v1/threads/{id}/usage` | | `Usage` | Safe |
| `GET /v1/threads/{id}/files` | query `path` (missing: the workspace itself) | `{entries: [{name, kind, bytes?}], truncated?}` or `{path, bytes, text?, truncated}` (see Files below); needs an `active` thread | Safe |
| `GET /v1/threads/{id}/tasks` | | `{tasks: [TaskInfo]}` (see Background tasks below); needs an `active` thread | Safe |
| `GET /v1/threads/{id}/tasks/{task_id}/output` | query `offset?`, `limit?` (bytes; default 64 KiB, at most 256 KiB) | `{task_id, text, offset, next_offset, total_bytes, state, exit_code?}`; needs an `active` thread. 404 `not_found` for a task the machine does not know, or a `task_id` that cannot be one (not 1 to 64 printable ASCII characters) | Safe |
| `POST /v1/threads/{id}/tasks/{task_id}/stop` | | `{task: TaskInfo}`, the task after the stop; needs an `active` thread. 404 `not_found` for a task the machine does not know, or a `task_id` that cannot be one | Stopping a task that has ended does nothing and answers the task as it is |
| `GET /v1/threads/{id}/diff` | | `{repos: [{path, base, diff, truncated}]}`, `base` being the base commit id (git's empty-tree id for a repository with no commit); needs an `active` thread; may take up to 65 seconds | Safe |
| `POST /v1/threads/{id}/desktop/live-view` | | `{url, kind, expires_at}`; needs an `active` thread | Each call signs a new URL, and counts against the limits below |
| `POST /v1/threads/{id}/desktop/control` | `holder` (`user`, `agent`) | 204. `user` needs an open live view of this thread (409 `desktop_unavailable` otherwise) | Sets the holder; repeating has no further effect |
| `POST /v1/threads/{id}/desktop/keepalive` | | 204. The user still drives the desktop: the idle clock starts again. Needs an `active` thread (409 `thread_not_active`), an open live view of it and the user holding control (409 `desktop_unavailable` otherwise) | Each call moves the clock, and counts against the limit below |

**Changing the model.** `PATCH …` with `model` or `effort` sets what the
thread runs on from its next turn; a turn never changes model or effort
part way. The two are set together: `model` without `effort` runs at that
model's default, and `effort` without `model` keeps the thread's model
(and must be one it takes). The `Thread` answered, and the `thread.patch`
every client of the user receives, show the new values at once.

They take effect when the thread is next idle: no turn open and no
message waiting for one. That is at once for an idle thread, or one with
no machine running; otherwise when the open turn ends, and a message
queued or steered into that turn runs in it, on the model it started
with. A message sent after the change, once the thread is idle, starts a
turn on the new model. Changing it again before then replaces the
change. A new model or effort starts a new prompt cache: the first call
of that turn reads none of the thread's earlier cache. A model call is
allowed only the model the thread runs on at that moment, as before; the
change never lets a thread call a model `GET /v1/models` does not list.
The new model must run in the thread's `harness`: a `claude_code` thread
changes only to another of Anthropic's models, a `pi` thread only to a
model that is not Anthropic's (else 400 `invalid_request`). The user must
be able to run it (else 400 `model_account_missing`).

`GET /v1/threads/{id}/events` returns events in ascending `seq` order in
both directions. With `after_seq=s` it returns the first `limit` events with
`seq > s`. With `before_seq=s` it returns the last `limit` events with
`seq < s`, still in ascending order, so a client pages backwards by passing
the lowest `seq` it holds. `last_seq` is the thread's newest `seq` at the
time of the call. Because `seq` has no gaps, a page that starts at `seq` 1 is
the start of the history.

**Files.** An entry's `kind` is `file`, `directory`, `symlink` or `other`;
`bytes` is omitted for a directory. A listing holds at most 2,000 entries,
sorted by name, and says `truncated: true` when the directory has more.
What the agent's secrets would show in a file or a diff is replaced as in
events (`[redacted:<NAME>]`). A directory listing is told from a file
by having `entries`. `text` is absent for a file that is not text.

**Background tasks.** A task is a process the agent started beside itself
(a test run, a build, a dev server); its output goes to a log in the
machine. `TaskInfo` is `{task_id, title, command, state, exit_code?, notify,
started_at, ended_at?, output_bytes}`: `state` is `running`, `exited`,
`stopped`, `timed_out` or `lost`, and `output_bytes` the size of its log.
The list holds the running tasks and the ended ones the machine still
remembers; `caught_up.tasks` carries the same list, and `task.started` and
`task.ended` events say when each started and ended ([events.md](events.md)).
`…/output` reads bytes of the log: `offset` and `next_offset` count bytes,
and with no `offset` it returns the last `limit` bytes; a `limit` above
256 KiB is cut to that. `text` is those bytes as UTF-8 with a broken
character replaced, and secrets replaced as in events. To follow a running
task, read again from `next_offset`. Stopping a task ends its process and
everything it started; it ends `stopped`, by `user`. A task does not keep a
machine awake once no turn is open; a machine that sleeps stops its tasks.
Like files and diffs, these requests are not use of the thread: they do
not move the idle clock. The machine answers within 20 seconds, else 503
`unavailable`.

**Pausing now.** `POST …/pause` moves an `active` thread into `pausing`
(`thread.state` reason `user_pause`) and answers once it has: its
work is saved in a capsule, then its machine is paused, exactly as when it
pauses for being idle, so nothing is lost and the next message resumes it.
While a turn runs, or a message waits for one, it is 409 `turn_open` and
nothing is done: abort the turn first (`POST …/abort`), then pause. A
thread whose machine is still starting (`waking`, or `active` before its
restore is done) is 409 `thread_not_active`; one with no machine running
answers 202 and nothing changes.

**Waking without a message.** `POST …/wake` moves a `warm` or `cold`
thread into `waking` (`thread.state` reason `user_wake`) and answers at
once; no input is made, so no turn starts. A `pausing` thread is woken once
its pause has ended. For an app that shows the machine: looking at it
never starts it, the user's tap does. A `failed` thread is retried by its
next message, not by this.

**Live view.** `POST …/desktop/live-view` starts the desktop if it is not
running, then returns a URL signed by the sandbox provider, scoped to the
desktop's port and expiring at `expires_at` (at most one hour ahead).
`kind` is `novnc_page` (an HTTPS page that runs a VNC viewer) or
`vnc_websocket` (a `wss` URL speaking RFB, for a native viewer). The client
calls again for a new URL when the old one expires. URLs are revoked when the
desktop stops or the thread leaves `active`.

- **The URL is the credential.** Whoever has it sees the desktop, and can
  type into it while the user holds control. A client opens it in a view
  of its own, never hands it to another app or a log, and drops it when
  the view closes. It lives 15 minutes by default.
- **Limits.** A thread has at most two live views: a third revokes the
  oldest. A user may ask for six a minute across their threads; more is
  429 `rate_limited` with `Retry-After` in seconds. The same holds, apart,
  for keepalives.
- **Watching does not keep the machine awake; driving does.** The
  live-view request counts as use once, like a message; watching does
  not. A thread watched and left alone goes idle and pauses like any
  other, the desktop stops, and the URL is revoked. While the user holds
  control, the client sends `POST …/desktop/keepalive` about once a minute
  while the view is open: each moves the idle clock, as typing in a
  terminal does. It stops when the user gives control back or closes the
  view, and the control plane refuses it whenever the user does not hold
  control. The desktop does not start again by itself after a pause: the
  client asks for a live view again.

**Control.** `POST …/desktop/control` with `user` lets the viewer's mouse
and keyboard reach the desktop and stops the agent's input tools (they
answer that the user has control); `agent` gives it back. Control returns
to the agent by itself when the thread's last live view expires or is
revoked and whenever the desktop stops; the client learns either from
`desktop.state` and from `caught_up.desktop`, and should show who holds
control from those, not from what it last asked for.

Taking control is a way to steer the agent's desktop, not a private
session. **It hides nothing from the agent and does not stop it**: the
desktop, its browser profile and everything typed there belong to the
agent's machine, and the agent's shell can still read the screen and act
on it. A client must say so before the user types a password or signs in
anywhere through the live view. To stop the agent, abort the turn.

**Artifacts.** An `artifact.created` event with `stored: true` names bytes
in Nanode's storage, fetched through the URL route above; one with a `url`
names something that lives elsewhere (a pull request). A stored artifact's
`mime` is one of `video/mp4`, `image/png`, `image/jpeg`, `text/plain`,
`application/octet-stream`, `application/zip` and `application/pdf`, and
its download is always served as an attachment with that type: a client
renders it by `kind` in a viewer of its own (a video player, an image
view) and never opens the URL as a page. A video's bytes are kept 30 days
(`expires_at`); after that the event and its title remain and the URL
route answers `artifact_not_found`.

`Thread`:

```json
{
  "id": "…", "title": "Fix flaky login test",
  "repo": { "provider": "github", "owner": "acme", "name": "web", "base_branch": "main" },
  "model": "claude-opus-5-5",
  "effort": "high",
  "state": "active",
  "harness": "pi",
  "rev": 311,
  "last_seq": 118,
  "last_read_seq": 112,
  "last_activity_at": "2026-12-03T01:02:03.123Z",
  "created_at": "2026-12-02T22:00:00.000Z",
  "archived": false,
  "waiting_for_slot": false,
  "pauses_at": "2026-12-03T01:07:03.123Z",
  "usage": { "input_tokens": 0, "output_tokens": 0, "cache_read_tokens": 0, "cache_write_tokens": 0,
             "model_calls": 0, "model_cost_usd_micros": 0,
             "sandbox_secs": 0, "sandbox_cost_usd_micros": 0, "stored_bytes": 0 }
}
```

- `model` and `effort` are what the thread's next turn runs on: the ones
  it was created with, or the last ones `PATCH` set (see Changing the
  model below). `effort` is absent when the model's own default applies.
  The model proxy sets it as `output_config.effort` on every model call
  the thread makes, so it is the same on every call of a turn and never
  breaks the prompt cache inside one.
- `harness` is the agent that runs the thread: `pi`, or `claude_code`
  (Anthropic's Claude Code; decision 0032). It is chosen by the model's
  provider when the thread is created and kept for the thread's life:
  `claude_code` when the model is Anthropic's, `pi` otherwise. Threads
  made before decision 0032 are `pi`. A response from a
  server older than the field has none: read it as `pi`. A client shows
  an unknown value as `pi`.
- `state` is one of the lifecycle states in [data-model.md](data-model.md).
  A client that wants only the plan's three states maps `waking`, `active`
  and `pausing` to active, `warm` and `archiving` to warm, and `cold` and
  `failed` to cold. A `deleting` thread is hidden. An unknown state is shown
  as the last one the client understood.
- `rev` increases every time any field of the thread changes, including
  `last_seq`. A client keeps the `Thread` with the highest `rev` it has seen
  and ignores an older one, whether it came from the API or a
  `thread.patch`.
- `last_activity_at` moves only when an input is accepted or the daemon
  appends an event, so housekeeping (state changes, capsules) does not
  reorder the thread list.
- `last_read_seq` is what the user has seen, set by `PUT …/read`. Unread
  means `last_seq > last_read_seq`.
- `waiting_for_slot` is true when the thread should be awake but has no
  machine yet: the user is at `max_active_threads`, the service is at its
  own limit, or the provider has no room. It wakes by itself when it can.
  Its place in the queue is not promised. A message that has waited an
  hour for a provider with no room fails the thread (`state: failed`); the
  user's next message tries again.
- A thread whose sandbox leaves a message untaken for 10 minutes has that
  message (and any others it owes a turn) cancelled (`input.cancelled`,
  reason `no_events`), gets a `notice` (`unavailable`), and is `failed`;
  the user's next message starts it again.
- `pauses_at` is present while the thread is `active` with no turn open:
  when its machine pauses if nothing uses it first (the idle clock plus
  the user's `idle_to_warm_secs`). Every use moves it: a message, the end
  of a turn that served one, a terminal, a live-view or control request, a
  keepalive. Under the service's own limit, while another user waits, an
  idle machine may pause sooner. `shuts_down_at` is present while the
  thread is `warm`: when its paused machine is destroyed and only the
  saved work is kept (`warm_to_cold_secs` after it paused); absent while
  the machine holds work no capsule has, since such a machine is kept.
  Both move with `rev`, also when the user changes either setting.
- `title` is always present (see `POST /v1/threads` for the server's choice
  when the client gives none).
- `parent_thread_id` is set on a thread another thread's agent started
  (a background session, daemon-protocol.md, Starting a thread), and
  omitted otherwise. Such a thread runs on its own, like any other; its
  first input is a `trigger.received` with source `thread`. When the
  parent is deleted the field goes, with a `thread.patch`.
- `repo` is omitted for a thread without a repository. Its `base_branch` is
  optional wherever the shape appears, but a stored thread's `repo` always
  has it: the control plane fills it in at creation.

`Usage` is the object above. Its model fields mean the same as in a turn's
`usage` ([events.md](events.md)); `sandbox_secs` and
`sandbox_cost_usd_micros` meter compute; `stored_bytes` is what the thread
holds in storage now.

`GET /v1/usage` sums the ledger between `from` (inclusive) and `to`
(exclusive); `from` after `to` is 400 `invalid_request`. `threads` lists
the user's threads that still exist. What deleted threads spent is in
`total` and nowhere else, so `total` can be more than the sum of
`threads`. `stored_bytes` is always the amount stored now, whatever the
period. The cost of storage has no field of its own: it counts toward the
monthly budget only.

### Account

| Method and path | Body or query | Returns | Repeat |
|---|---|---|---|
| `GET /v1/me` | | `{user_id, settings, limits}` | Safe |
| `DELETE /v1/me` | | 202. Starts deleting the account and everything it holds (Deleting the account). | 202 while it is being deleted, and again afterwards if the sign-in user still exists |
| `PATCH /v1/me/settings` | any of the settings below; `notify` may hold only some of its flags | `settings` | Sets values; repeating has no further effect |
| `GET /v1/usage` | query `from?`, `to?` (RFC 3339 timestamps) | `{total: Usage, threads: [{thread_id, title, usage}]}` | Safe |
| `GET /v1/models` | | `{models: [ModelInfo]}`: the models a thread may use, in the order a picker shows them. `ModelInfo` is `{id, name, provider, available, description?, efforts?, default_effort?, featured}`: `name` is for people (`Opus 5.5`), `provider` is `anthropic` or `openai`, `available` is whether this user can run it now: they have a plan or an API key of their own connected for that provider and not `needs_sign_in` (a `limited` plan counts: it comes back when it resets; the server has no model key of its own, Model accounts), `efforts` the values `effort` may take, least first (absent: the model takes none), and `featured` puts it in the picker's first list; the rest go under "More models". A model the server's catalog does not know is listed with its id as its name and nothing else. | Safe |
| `PUT /v1/devices/{device_id}` | `apns_token` (hex), `environment` (`sandbox`, `production`; anything else is 400 `invalid_request`), `bundle_id` (one of the apps the service is configured to push to; any other is 400 `invalid_request`. When the service sends no pushes, any bundle id of the right shape is stored: letters, digits, dots and dashes, at most 155 characters) | 204. A `device_id` that is not a UUID is 400 `invalid_request`. Registers the device for push. An APNs token belongs to one device of one user at a time: registering it removes it from any other device row, of any user. A user has at most 10 devices with a token: registering an eleventh is 400 `invalid_request`, while registering a `device_id` the user already has is always allowed. | Upsert; repeating has no further effect |
| `DELETE /v1/devices/{device_id}` | | 204. Its Live Activity is forgotten too. | 204 whether or not the device exists |
| `PUT /v1/devices/{device_id}/activity` | `token` (hex), `key` (32 bytes in base64), `environment`, `bundle_id` (both as above), `started_at` | 204. The device shows a Live Activity, and its news goes to this token, sealed with this key (Live Activities). It replaces the one the device had, and a token belongs to one device. The device need not be registered for push. 400 `invalid_request` for anything malformed, for an eleventh device with one, and when the service sends no pushes: the activity would never hear anything, so the client takes it down. | Upsert |
| `DELETE /v1/devices/{device_id}/activity` | | 204. The device shows none any more. | 204 whether or not it had one |
| `GET /v1/secrets` | | `{secrets: [{name, updated_at}]}`; values are never returned | Safe |
| `PUT /v1/secrets/{name}` | `value` (1 byte to 64 KiB, no NUL byte) | 204. `name` matches `[A-Z_][A-Z0-9_]{0,63}` and is not reserved; else 400 `invalid_request`. Reserved are names the machine sets itself and names that would change how the agent's own programs run or where their traffic goes: `PATH`, `HOME`, `USER`, `SHELL`, `TERM`, `ENV`, `BASH_ENV`, `PROMPT_COMMAND`, `PS0`, `PS1`, `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`, `NODE_OPTIONS`, `NODE_EXTRA_CA_CERTS`, `SSL_CERT_FILE`, `SSL_CERT_DIR`, `CURL_CA_BUNDLE`, `REQUESTS_CA_BUNDLE`, `GIT_SSH_COMMAND`, `GIT_PROXY_COMMAND`, `GIT_ASKPASS`, `GIT_TERMINAL_PROMPT`, and any name starting `NANODE_`, `PI_`, `LD_` or `GIT_CONFIG_`. A user has at most 100 secrets, and their values together hold at most 256 KiB (400 `invalid_request` past either): the values travel in a process's environment, which the machine bounds. | Upsert |
| `DELETE /v1/secrets/{name}` | | 204 | 204 whether or not it exists |
| `GET /v1/model-accounts` | | `{providers: [ProviderAccount]}`, one per provider the server runs, in the order a page shows them (Model accounts) | Safe |
| `PUT /v1/model-accounts/{provider}/api-key` | `key`: the provider's API key (1 to 512 bytes, no whitespace) | `ProviderAccount`. The control plane checks the key with the provider (one model-list call) before it stores it; it replaces any key the user had for that provider and leaves their plan as it is. 400 `invalid_api_key` when the provider refuses it, 502 `model_error` when the provider cannot be reached, 404 `not_found` for a provider the server does not run. A user may try 10 times a minute (429 `rate_limited`). | Upsert |
| `DELETE /v1/model-accounts/{provider}/api-key` | | 204. Forgets the user's key for that provider; their plan stays. Calls that would have fallen back to the key while the plan is used up stop with `usage_limit` (or `model_account_missing` with no plan) until one is connected again. 404 `not_found` for a provider the server does not run. | 204 whether or not it existed |
| `POST /v1/model-accounts/openai/chatgpt` | `redirect_uri`: `http://127.0.0.1:<port>/auth/callback`, the address the client listens on (anything else is 400 `invalid_request`) | `{authorize_url, expires_at}`: open `authorize_url` in a browser; it is good for ten minutes. 503 `unavailable` when this server does not offer ChatGPT sign-in. 6 a minute (429 `rate_limited`). | Each call starts a new sign-in |
| `POST /v1/model-accounts/openai/chatgpt/finish` | `state`, `code`, and `client_id` when present: the query of the request the browser sent to `redirect_uri` (a later sign-in, reusing the issued client id, may come back without it) | `ProviderAccount`. The sign-in replaces any ChatGPT sign-in the user had (starting `ok`, not `limited`) and leaves their OpenAI key as it is. 400 `invalid_request` when `state` is unknown, used, older than ten minutes or another user's, or OpenAI refuses the code; 400 `plan_not_eligible` when the ChatGPT account did not grant plan use (`chatgpt.tokens.use.direct`). | A `state` works once |
| `DELETE /v1/model-accounts/openai/chatgpt` | | 204. Forgets the ChatGPT sign-in and revokes it with OpenAI, as far as OpenAI answers; the user's OpenAI key stays, and runs OpenAI's models from the next call. | 204 whether or not it existed |
| `PUT /v1/model-accounts/anthropic/claude-plan` | `token`: what `claude setup-token` printed on the user's own computer | `ProviderAccount`. The token is checked for its shape only (it starts `sk-ant-oat`, has no whitespace, and is 1 to 512 bytes; else 400 `invalid_request`): the server never sends it to Anthropic, and the first Claude Code run is the real check. It replaces any plan the user had and starts `ok`. 404 `not_found` for any provider but `anthropic`. Counts toward the 10 a minute of `PUT …/api-key` (429 `rate_limited`). | Upsert |
| `DELETE /v1/model-accounts/anthropic/claude-plan` | | 204. Forgets the plan. Existing Claude Code threads stay Claude Code and run on the user's own Anthropic API key, if any. 404 `not_found` for any provider but `anthropic`. | 204 whether or not it existed |
| `GET /v1/github/repos` | | `{github_login?, installations: [{installation_id, account, repos: [{owner, name, default_branch}]}]}`: the repositories the user has linked (see Linking GitHub below). `github_login` is absent when nothing is linked. | Safe |
| `GET /v1/github/install-url` | | `{url, authorize_url, expires_at}`. `url` is where the user installs Nanode's GitHub App or adds repositories to it; `authorize_url` is where a user whose repositories already have the App lets Nanode read again which of them they can reach. Both are opened in a browser and both end at the linking page below. They are good for ten minutes. A user may ask 6 times a minute (429 `rate_limited`). 503 `unavailable` when the service has no GitHub App configured. | Each call makes new URLs |
| `POST /v1/github/link` | `code`: the link code the linking page showed | 204: the user's GitHub account and repositories are now what the page listed. 400 `invalid_request` when the code is unknown, used, older than ten minutes, or was made for another user's `install-url` (nothing says which, and such a try does not use the code up). | A code works once |
| `DELETE /v1/github/link` | | 204. Forgets the user's GitHub account and repositories. Threads keep their history; their next git or GitHub call is refused. | 204 whether or not anything was linked |

Settings, with their defaults and the ranges `PATCH /v1/me/settings` accepts
(anything else is 400 `setting_out_of_range`):

| Setting | Default | Range |
|---|---|---|
| `idle_to_warm_secs` | 300 | 60 to 86400 |
| `warm_to_cold_secs` | 259200 | 3600 to 2592000 |
| `max_active_threads` | 5 | 1 to `limits.max_active_threads` |
| `max_turn_secs` | 7200 | 300 to 86400 |
| `thread_budget_usd_micros` | 0 | 0 or more; 0 means no budget |
| `monthly_budget_usd_micros` | 0 | 0 or more; 0 means no budget |
| `default_model` | the server's default | an `id` from `GET /v1/models` (else 400 `unknown_model`); one the user cannot run is 400 `model_account_missing` |
| `notify` | all true | `{turn_done, needs_input, artifact}`, booleans |

**Deleting the account.** `DELETE /v1/me` needs a token issued in the
last 5 minutes (its `iat`): a client refreshes its session just before
the call. An older one is 403 `recent_sign_in_required` and nothing is
done, so a token someone copied an hour ago cannot destroy the account.
The call answers 202 once the first step is done, and the rest happens in
the background, carried on by the reaper if the service stops in the
middle:

1. At once, in one step: the user's secrets, GitHub link and devices are
   deleted, and every thread starts being deleted. From that moment every
   other request with the user's token is 409 `account_deleting`, their
   WebSockets are closed with 4403 (also when the caller hung up before
   the answer), no trigger wakes their threads, and a
   machine of theirs that is still running gets no secret and no git
   credential.
2. Every thread is deleted as `DELETE /v1/threads/{id}` deletes one: its
   machines are destroyed first, then its stored objects, then its rows.
3. Then every stored object still under the user's name is deleted (an
   upload that was in flight can leave one), and their settings. Their
   usage rows are kept without the user's id, so the service's own spend
   still adds up.
4. Last, when the service holds the sign-in provider's admin key, the
   sign-in user is deleted. When it does not hold one, the sign-in user
   stays: signing in again finds an empty account with default settings,
   and `DELETE /v1/me` answers 202 again. `GET /v1/me` says which in
   `limits.deletes_sign_in` (a boolean), so a client can tell the user
   before they confirm.

A token issued before the deletion finished stays refused (409
`account_deleting`) for as long as it lives, on every route, so an old
token on another device cannot bring the account back; one issued
afterwards, by signing in again, starts the empty account of step 4.

There is no undo. A client asks the user to confirm, signs out when it
gets the 202, and treats 409 `account_deleting` and close code 4403 from
then on as "signed out". What is deleted is what Nanode stores. Not
deleted, and worth telling the user: commits, branches and pull requests
on GitHub (and Nanode's GitHub App there, which the user removes
themselves); whatever the model provider and the sandbox provider keep
by their own retention rules; and the service's logs, which hold ids and
no content.

**Secrets.** A secret is a named value the user gives their agents, such
as an API key. It is stored encrypted, is never returned by any route, and
is put in the environment of the agent and of the thread's terminals, under
its name, in every thread of the user. A thread that is running when a
secret changes gets the new value in terminals opened from then on and in
the agent when its machine next starts; what the agent prints is scrubbed
of the new value at once. In events and in streamed text a secret's value
of 8 characters or more is replaced by `[redacted:<NAME>]`; in a terminal
it is not (the user is looking at their own shell).

**Model accounts.** The operator holds no model key (decision 0033):
every model call is paid by the user who makes it, on their plan or on
their own API key, which the server stores for them, sealed. For each provider a user may connect a **plan**
(a subscription: a Claude plan for Anthropic, a ChatGPT sign-in for
OpenAI) and an **API key**, one of each, both at once. The plan pays
first; when the provider says it is used up, the user's key takes over
until the plan resets, and then the plan pays again. A user with neither
for a provider cannot run its models (`model_account_missing`).
`ProviderAccount` is:

```json
{"provider": "openai", "name": "OpenAI",
 "methods": ["chatgpt", "api_key"],
 "plan": {"kind": "chatgpt", "label": "maya@example.com", "name": "plus",
          "connected_at": "2026-12-11T09:00:00.000Z",
          "status": "limited", "resets_at": "2026-12-11T14:00:00.000Z"},
 "key":  {"label": "sk-proj-…9f3c", "connected_at": "2026-12-11T09:05:00.000Z",
          "status": "ok"}}
```

- `methods`: the ways this server lets the user connect, in the order a
  page offers them, the plan's way first: for `openai`, `chatgpt` when
  the server offers ChatGPT sign-in (`NANODE_CHATGPT_SIGN_IN=on`); for
  `anthropic`, always `claude_plan`; then `api_key`.
- `plan`: absent when the user has connected none; present whenever one
  is stored, even when the server no longer offers its method, so the
  user can see it and remove it. `kind` is `chatgpt` or `claude_plan`.
  `label` is what a person recognises it by: a ChatGPT sign-in's email,
  or a Claude plan token's first characters and last four
  (`sk-ant-oat01…abcd`). `name` is the
  plan's name as the provider writes it (`plus`), when it says.
  `status` is `ok`; `limited` when the provider found it used up, with
  `resets_at` (a plan whose `resets_at` has passed reads `ok`, with no
  `resets_at`); or `needs_sign_in` when the provider refused it: the user
  signs in to ChatGPT again, or runs `claude setup-token` again and
  pastes the new token. A ChatGPT plan's `resets_at` is OpenAI's when it
  says one, else five hours after the limit was hit (OpenAI's own sign-in
  docs give no reset time); it is never more than eight days ahead.
- `key`: absent when the user has connected none. `label` is the key's
  first characters and last four (`sk-ant-api03…a1b2`). `status` is `ok`,
  or `needs_sign_in` when the provider refused it (a key revoked): the
  user connects one again.

Which credential a call runs on:

- **OpenAI** (Pi): the ChatGPT plan when it is connected, `ok`, and not
  `limited` (or `limited` with `resets_at` passed); else the user's OpenAI
  key; else the call stops. When OpenAI answers a plan call that the plan
  is used up, the control plane marks the plan `limited` and makes the
  same call again on the user's key, before anything of the answer
  reaches the machine, so the turn goes on without a break; with no key,
  the turn ends with `usage_limit`, whose message says when the plan
  resets. Later calls run on the key until then.
- **Anthropic**: Anthropic's models run in Claude Code
  (`harness: claude_code`), on the Claude plan first. When the plan is
  used up, or there is none, they run on the user's own Anthropic API
  key, and go back to the plan after it resets. Plan calls go from the
  machine straight to Anthropic, so the server meters none of them. A
  `pi` thread made before decision 0032 on one of Anthropic's models
  runs on the key alone.

Calls on a plan cost nothing in Nanode's figures; calls on the user's
key are metered `paid_by: user_key` at the provider's list price and
count toward the user's budgets.

A credential is stored encrypted, as a secret is, and is never returned,
logged or given to a machine; the model proxy adds it to each call. The
one exception is a Claude plan's token, which only Claude Code itself can
use: it is given to the user's own Claude Code threads' machines, for the
`claude` process alone (daemon-protocol.md, Claude plan). The service
does not start without an encryption key (deploy.md).

**Signing in with ChatGPT.** OpenAI's sign-in returns to a loopback
address only, so the client listens on one while the user signs in:

1. The client starts listening on `127.0.0.1` at a port of its choosing
   and calls `POST /v1/model-accounts/openai/chatgpt` with that address.
   The control plane makes the PKCE verifier, a `state` and a `nonce`
   for this user and keeps them for ten minutes. While a ChatGPT account
   is connected, the sign-in is that account signing in again and names
   the client id OpenAI issued to it; with none connected, it registers
   Nanode anew (`dynamic_agent_client`), so any ChatGPT account may be
   connected. To switch accounts, disconnect first: OpenAI refuses an
   account other than the one a client id was issued to.
2. The client opens `authorize_url` in the system's sign-in sheet. The
   user signs in to ChatGPT and allows Nanode to use their plan. OpenAI
   sends the browser to `redirect_uri` with `code`, `state` and, for a
   registration, the `client_id` it issued; the client answers that request with a short
   page saying to return to the app, and closes the sheet.
3. The client sends the three values to `…/chatgpt/finish`. The control
   plane exchanges the code, checks the answer, and stores the tokens.
   From then on it refreshes them itself.

The tokens never reach the client. Usage of the plan is OpenAI's to
show: a client links to `https://chatgpt.com/settings/usage`.

**Linking GitHub.** Nanode works on a repository with the rights of its
GitHub App's installation, which may cover more than the person may touch.
So a user may use a repository only when all of these hold: the App is
installed on it; the user has proved, by signing in to GitHub, which GitHub
account is theirs; and that account can push to the repository. Linking
establishes the first two and a first answer to the third:

1. The client opens `url` or `authorize_url` from
   `GET /v1/github/install-url` in a browser. Each carries a `state`: a
   random value the control plane made for this user and remembers for
   ten minutes. Both are pages on GitHub's own site (the control plane
   builds them, and the address it exchanges `code` at, on the GitHub
   web address it is configured with, `GITHUB_GIT_URL`).
2. GitHub sends the browser to `GET /v1/github/callback` with `code` and
   `state` (and `installation_id`, which is ignored: anyone can type one).
   The control plane checks `state`, which works once; exchanges `code`
   for a token of the GitHub user; reads who they are and, as them, every
   installation of the App they can reach and the repositories in each
   that they can push to; and drops the token. Nothing is linked yet.
3. The callback answers a page that names the GitHub account and the
   repositories and shows a **link code**, good for ten minutes. Nothing
   in a browser can finish the link. When the service is configured with
   the app's address (`NANODE_APP_LINK_URL`), the page has a link that
   opens `<that address>?code=<link code>`; it always shows the code to
   copy, for a client that cannot be opened that way.
4. The client, signed in, sends the code to `POST /v1/github/link`. Only
   then is the link written, and only when the caller is the user the
   `state` of step 1 was made for: the user's GitHub account and
   repositories are **replaced** by what was read in step 2.

Step 4 exists because the link of step 1 can be sent to someone else, and
GitHub does not ask again for an App a person has already authorised. A
person tricked into opening another user's link reaches a page with a
code that only that other user's client could use, and the other user
never sees it; the person's own client, given the code, is refused. The
page says not to give the code to anyone. A client shows the code's entry
only as part of a linking it started itself.

A user has one GitHub account linked at a time. The callback is for
browsers: it takes no `Authorization` header, answers small HTML pages
with no script, cannot be framed, and says nothing more than "not linked,
start again from the app" when something is wrong.

When a thread is created on a repository, and whenever its machine uses
git or opens a pull request, the control plane also asks GitHub, with the
installation's own token, whether the linked GitHub account can still push
to that repository (the answer is kept for five minutes). Someone removed
from an organization therefore loses its repositories in Nanode within
five minutes, without linking again; someone given a new repository links
again to see it. A repository that fails any of the checks is answered
`repo_not_accessible`.

`limits` holds the server's caps: `max_active_threads`, the largest a
user may set, and `deletes_sign_in`, whether deleting the account also
deletes the sign-in user (Deleting the account). A reader ignores caps it
does not know.

### Other

`GET /healthz` returns 200 with `{ok: true, version}` and needs no token.

## WebSocket

`GET /v1/ws?device_id=<device_id>`, upgraded to a WebSocket, with the same
`Authorization` header. Text frames are JSON objects with an `op` field.
Binary frames carry terminal bytes.

One socket carries every thread the client has open, the thread list, and any
attached terminals. A device has at most one socket: a new socket with the
same `device_id` replaces the old one, which the server closes with 4409.

The upgrade always completes. A missing, invalid or expired token is then
answered with close code 4401, and a missing or malformed `device_id` with
4400, so a client sees the reason in the close code rather than as a failed
HTTP upgrade.

### Opening

1. The server sends `ready`, which states the protocol version. The client
   states none.
2. The client sends `presence`, then one `subscribe` per open thread,
   stating the last `seq` it applied, or no `seq` to start from the latest.
3. For each `subscribe` the server registers the thread's live listener,
   sends `baseline`, reads the missed events from Postgres and sends them,
   sends the live events that arrived meanwhile minus any already sent, then
   sends `caught_up` with the snapshot of open items. From then on events
   and deltas arrive live.

```json
→ { "op": "subscribe", "thread_id": "…", "after_seq": 96 }
← { "op": "baseline", "thread_id": "…", "thread": { } }
← { "op": "event", "event": { "thread_id": "…", "seq": 97, "…": "…" } }
← …
← { "op": "caught_up", "thread_id": "…", "seq": 118,
    "open_items": [ { "item_id": "it_17", "kind": "text", "text": "So far I have", "text_offset": 0 } ],
    "terminals": [ { "terminal_id": "agent", "title": "agent", "owner": "agent", "cols": 120, "rows": 32 } ],
    "tasks": [ { "task_id": "task_2", "title": "Dev server", "command": "npm run dev", "state": "running",
                 "notify": false, "started_at": "2026-12-09T10:00:02.000Z", "output_bytes": 18322 } ],
    "desktop": { "running": false, "control": "agent" } }
```

`caught_up` is the snapshot taken at `seq`: the thread's state as of the
last event sent. `open_items` has one entry per item that had started and
not completed by then (an item streams one kind of text: `text` for an
agent message, `reasoning`, or `tool_output` for a tool call; one that has
streamed nothing yet has empty text at offset 0), with the text the control plane held
for it (the last 256 KiB, for `tool_output` only the last 32 KiB, with
`text_offset` counting what was cut). The client sets its held text for each to the snapshot and
applies deltas from there ([events.md](events.md), guarantee 10).
`terminals` are the open terminals, `tasks` the background tasks as the
machine last reported them with the `task.started` and `task.ended` events
up to `seq` applied, so the list agrees with those events (omitted when
there are none; absent reads as empty; at most 8 running and 32 ended
tasks, each `title` and `command` at most 512 bytes) and `desktop` the
desktop's state.

**From the latest event.** A `subscribe` without `after_seq` replays
nothing: the server sends `baseline`, then `caught_up` at the thread's
current `seq`. A client that opens a thread it has no history for does this
and pages backwards with `GET …/events?before_seq=`.

If more than 2000 events are missing the server does not replay them. It
sends `{ "op": "resync", "thread_id": "…", "last_seq": 118 }` instead of
`baseline`; the client pages through `GET /v1/threads/{id}/events` and
subscribes again, or subscribes from the latest event.

A second `subscribe` for a thread already subscribed restarts its opening
sequence. Subscribing to a thread that does not exist or is another user's
gets `error` with `thread_not_found`.

### Client to server

| `op` | Fields | Reply | Repeat |
|---|---|---|---|
| `presence` | `state` (`foreground`, `background`), `thread_id?` (the thread on screen, when `foreground`) | none | Replaces the previous presence |
| `subscribe` | `thread_id`, `after_seq?` | `baseline`, events, `caught_up` (or `resync`) | Restarts the opening sequence |
| `unsubscribe` | `thread_id` | none | No effect if not subscribed |
| `send` | `thread_id`, `client_msg_id`, `text`, `mode?` (`queue`, `steer`; default `queue`) | `ack` with the message's `seq`, or `error` | Same as `POST …/messages`: the original `seq` |
| `abort` | `thread_id` | none; the turn ends with `status: aborted` | Same as `POST …/abort` |
| `approve` | `thread_id`, `approval_id`, `decision` | none; `approval.resolved` follows, or `error` | Same as `POST …/approvals/{approval_id}` |
| `term.open` | `thread_id`, `terminal_id?`, `cols`, `rows`, `req_id`, `no_wake?` | `term.attached`, or `error` | With `terminal_id`: attaches again on a new channel. Without: creates another terminal each time. |
| `term.resize` | `channel`, `cols`, `rows` | none | Sets the size |
| `term.detach` | `channel` | none | No effect on a channel already detached |
| `auth` | `token` | `auth.ok`, or close 4401; close 4403 when the user may not use the service or the account is being deleted | Sent whenever the client refreshes its session |
| `ping` | `t?` (any JSON value) | `pong` with the same `t`, echoed as sent | |

A socket is `background` until its first `presence`. The client sends
`presence` whenever the app moves between foreground and background or the
thread on screen changes.

`mode` on `send` is described with `message.user` in
[events.md](events.md): `queue` waits for the agent to finish what it is
doing and is taken into the same turn; `steer` is taken in at the next point
the agent can accept it.

Sending to a thread that is asleep wakes it. The message is stored and
acknowledged at once; it is delivered when the thread is active. Messages
sent while a thread wakes are delivered in the order they were accepted.

`term.open` without `terminal_id` creates a new user terminal. With one, it
attaches to that terminal; `agent` is the terminal the agent's shell commands
run in. Opening a terminal wakes the thread like a message does, unless it
says `no_wake: true`: then a thread that is not `active` or `waking` is
refused at once with `thread_not_active` and stays asleep, which is how an
app attaches by itself without starting a machine nobody asked for. Each attach
gets a new channel number; channel numbers start at 1 and are never reused on
a socket. `term.attached` is sent before any output frame for its channel.

A socket holds at most 8 attached channels and a thread at most 16 across
all sockets; a thread has at most 8 user terminals. One more is refused
with `terminal_limit`. `cols` is 2 to 500 and `rows` 1 to 200 (else
`invalid_request`). `term.open` on a thread that is asleep is answered when
the thread is active, or with `unavailable` after 90 seconds; on a thread
that cannot run (`failed`, `deleting`, archived) it is refused at once
with `thread_not_active`.

`term.closed` ends a channel. With `exit_code` the terminal's shell has
ended and the terminal is gone. Without it the attach ended and the
terminal may still be there: the thread went to sleep, the connection to
its machine was lost, or the client detached. The client attaches again
with `term.open` and the `terminal_id`; scrollback is sent again from the
start, so the client clears what it showed.

A terminal lives in the thread's machine. It survives the thread going to
sleep for a while (`warm`: its programs are frozen and carry on), and is
gone, with its scrollback, once the thread is restored on a new machine.
An attached terminal that is producing output, or being typed into, keeps
the thread awake; an open terminal nobody is attached to does not.

`auth` replaces the token the socket was opened with. The new token must be
valid and for the same user; otherwise the server closes the socket with
4401. A token is accepted up to 30 seconds past its expiry when a request
arrives or a socket opens. A socket whose token expires without a fresh `auth` is closed, at the expiry itself, with
4401.

### Server to client

| `op` | Fields |
|---|---|
| `ready` | `protocol` (1), `user_id`, `device_id`, `server_time` |
| `baseline` | `thread_id`, `thread` (`Thread`) |
| `event` | `event` (an envelope from [events.md](events.md)) |
| `caught_up` | `thread_id`, `seq`, `open_items` (`[{item_id, kind, text, text_offset}]`), `terminals` (`[{terminal_id, title, owner, cols, rows}]`), `tasks?` (`[TaskInfo]`), `desktop` (`{running, control}`) |
| `resync` | `thread_id`, `last_seq` |
| `delta` | `thread_id`, `item_id`, `kind`, `offset`, `text` |
| `thread.patch` | `thread` (the whole `Thread`), or `thread_id`, `rev` and `deleted: true` |
| `ack` | `client_msg_id`, `thread_id`, `seq` |
| `auth.ok` | `user_id`, `expires_at` (of the new token) |
| `term.attached` | `req_id`, `thread_id`, `terminal_id`, `channel`, `cols`, `rows` |
| `term.closed` | `channel`, `exit_code?` |
| `error` | `code`, `message`, `ref?` (the `client_msg_id`, `req_id`, `approval_id` or `thread_id` of the op it answers) |
| `pong` | `t?` |

`thread.patch` is sent for every thread the user owns, subscribed or not, so
the thread list stays current over the same socket. It carries the whole
`Thread`; the client applies it only if its `rev` is higher than the one it
holds. The server may coalesce patches for a thread. Patches are not
numbered; a client that reconnects re-reads `GET /v1/threads`. When a
deleted thread's rows are gone, the server sends `deleted: true` once.

### Binary frames

```
byte 0      kind: 1 = terminal input (client to server), 2 = terminal output (server to client)
bytes 1-2   channel, unsigned 16-bit big-endian, from term.attached
bytes 3-    raw terminal bytes, possibly none
```

Terminal bytes are forwarded as they arrive, unchanged, and are never
batched with events. They are written by whatever runs in the machine, so
a client's terminal emulator must not let them act on the device: it
answers no query whose answer says something about the device or the
user (clipboard read by OSC 52, title and icon reports, colour reports:
every answer would be typed into the agent's shell), does not write the
clipboard without the user agreeing, and shows a hyperlink's target
before opening it. Answers that only describe the terminal's own state
(the cursor's position, the terminal's type and size) are fine, and
full-screen programs wait for them.

**Whose terminal it is.** Every terminal's shell runs as the agent's user
in the agent's home, a user terminal like the agent's own. The agent can
therefore see what is typed into any terminal and change how its shell
behaves (it owns the shell's start-up files and history). A client says
so where a terminal is opened, as it does for the desktop: nothing typed
there is hidden from the agent. On attach the server first sends the terminal's recent scrollback
(at most 256 KiB) as ordinary output frames. Terminal bytes are never
stored outside the thread's machine.

An input frame carries at most 64 KiB; a longer one closes the socket with
1009, as does any frame over the socket's 1 MiB limit. A frame for a
channel the socket does not hold is dropped. A client that sends input
faster than the machine takes it is slowed down (the server stops reading
the socket for a moment), not buffered without end.

An output frame carries at most 64 KiB; a longer read arrives as several
frames. The server holds at most 4 MiB of unsent terminal output for a
socket; a client that falls further behind is closed with 4408.

### Closing

| Code | Meaning | What the client does |
|---|---|---|
| 1000, 1001 | Normal | Reconnect when it next needs the socket |
| 1009 | A frame too large (a terminal input frame over 64 KiB, or any frame over 1 MiB) | Fix the client; reconnect |
| 1011 | The server could not set the connection up | Reconnect with backoff |
| 1012 | Server restarting | Reconnect with backoff |
| 4400 | Bad upgrade request (missing or malformed `device_id`) | Fix the request; do not retry unchanged |
| 4401 | Token missing, invalid or expired | Refresh the session, then reconnect |
| 4403 | The account is being deleted, or the user may not use this service | Sign out; do not reconnect |
| 4408 | Client too slow to keep up | Reconnect and resubscribe |
| 4409 | Replaced by a newer socket from the same device | Do not reconnect from this socket |
| 4429 | Too many connections for this user | Back off |

The server sends a WebSocket ping every 20 seconds and closes a connection
that misses two. A client reconnects with exponential backoff starting at
0.5 seconds, capped at 15 seconds, with jitter.

## Push notifications

The control plane sends an APNs push when a turn ends, when an approval is
requested, and when a video or pull-request artifact is created, according to
the user's `notify` settings. Pushes go to each of the user's devices that
has a registered token, decided per device: a device is skipped only when
its own socket is open, its last `presence` is `foreground`, and its
`thread_id` is the thread the push is about. The payload carries
`thread_id`, `seq` and a `kind` (`turn_done`, `needs_input`, `artifact`) as
top-level keys beside `aps`, so the app can open the thread and resume from
its own last `seq`. A token APNs
reports as unregistered, invalid, or not for the app's bundle id is removed
from its device, unless the device registered again after that push was
sent.

A turn the user aborted sends no push; every other end of a turn does. Each
event that qualifies is its own push, but a push still waiting to be sent is
replaced by a newer one about the same thread and `kind`. A user's pushes
are sent one at a time, in the order their events were committed, and at
about one a second after a burst of five; at most 32 wait per user, and
beyond that the user's oldest waiting push is dropped. Waiting pushes are
held in memory only and are lost if the service restarts. The alert text
is fixed per `kind` and never holds a thread's title, a message, a file
name or a repository name: what a thread is about stays off the lock screen
and out of Apple's hands (what a Live Activity shows is the exception, and sealed: below). Pushes of one thread and `kind` replace each other on the device
(`apns-collapse-id`) and group by thread (`aps.thread-id`).

A device with a Live Activity gets `turn_done` and `needs_input` through
it, with the same fixed text, and not as a push of their own, unless the
activity cannot be reached.

## Live Activities

A phone shows one activity for all the user's threads (decision
[0036](../decisions/0036-ios-live-activity.md)). It puts it up, registers
it (`PUT /v1/devices/{device_id}/activity`), and from then on the control
plane writes everything it shows. Each update is an APNs push of type
`liveactivity` to `<bundle_id>.push-type.liveactivity`, whose
`content-state` is `{"sealed": <base64>}`: a `LiveNews` in JSON under
AES-256-GCM with the registered key, as nonce (12 bytes), ciphertext and
tag (16 bytes), with `nanode/live/v1` as associated data. Apple and
whoever else carries it learn nothing of what it says. The device makes a
key for each activity and keeps it in the activity's attributes, which no
push carries; the control plane stores it sealed. The whole push is under
Apple's 4,096 bytes.

`LiveNews` is all there is to show, never a change to what was:

| Field | Holds |
|---|---|
| `n` | Counts the activity's updates |
| `at` | When the control plane wrote it |
| `threads` | At most three `LiveThread`: the one that needs the user, then running ones, then ended ones |
| `more` | How many more there are |

`LiveThread` is `{thread_id, title, phase, since, until?, last?, now?,
task?, ask?, end?, said?, problem?, pull_request?, video?}`:

| Field | Holds |
|---|---|
| `phase` | `starting` (its machine is being made or woken for an input), `working`, `waiting` (for a background task, whose title is `task`), `asking`, `ended` |
| `since`, `until` | When the turn began, or the input came that starts it; when its clock stopped (it asks, or it ended) |
| `last`, `now` | The main agent's last finished call of the turn, and the item open now: an `Item` as in `events.md` |
| `ask` | The oldest approval that waits: the data of `approval.requested` |
| `end` | The data of `turn.completed`, without `usage` |
| `said` | The agent's last words in a turn that completed |
| `problem` | Why the thread failed outside a turn |
| `pull_request`, `video` | The turn's newest artifact of that kind |

Long text is cut, and a cut string ends in `…[<n> bytes cut]`. A detail of `ask` that is
not whole is cut so or null: a client must not offer to approve what it
cannot show whole.

A thread that ended stays for 30 minutes, or until the user has read to its
end (`last_read_seq`). With nothing left to show the control plane ends the
activity, and forgets it. What the user waits for (a turn's start and end, a
question and its answer) goes at once, at priority 10; the rest at most
every 5 seconds, at priority 5. The news is sent again even if nothing
changed: every 10 seconds while a thread is `starting` or `working`, so
that the activity moves (decision 0036), and every 4 minutes while one is
`waiting` or `asking`. `stale-date` is 10 minutes after each: past it the
client says when it last heard something. A token APNs reports as gone is
forgotten.

## Codes

Every `code` a client can meet, wherever it appears. **Where** is the HTTP
status for API errors (the same code arrives in a WebSocket `error` op when
the op failed for that reason), `turn` for `turn.completed.error.code`, and
`notice` for `notice.code`.

| Code | Where | Meaning |
|---|---|---|
| `invalid_request` | 400 | Malformed JSON, a missing or wrongly typed field, or `after_seq` with `before_seq` |
| `setting_out_of_range` | 400 | A setting outside its range |
| `unknown_model` | 400 | A model that `GET /v1/models` does not list |
| `model_account_missing` | 400; turn | The user has neither a plan nor an API key connected for the model's provider, or the provider refused what they have (Model accounts). As a turn error: it was disconnected, or the provider stopped accepting it |
| `invalid_api_key` | 400 | The provider refused the API key given |
| `plan_not_eligible` | 400 | The ChatGPT sign-in did not grant use of the plan, or the plan is not one other apps may use (Plus and Pro are) |
| `repo_not_accessible` | 400 | The repository is not one the user has linked, or their GitHub account can no longer push to it (Linking GitHub) |
| `unauthorized` | 401 | Token missing, invalid or expired |
| `thread_not_found` | 404 | No such thread, or another user's |
| `approval_not_found` | 404 | No such approval in this thread |
| `artifact_not_found` | 404 | No such artifact in this thread, or its bytes have expired |
| `terminal_not_found` | 404 | `term.open` named a terminal that does not exist |
| `path_not_found` | 404 | `GET …/files` named a path that does not exist |
| `not_allowed` | 403 | The signed-in user is not one the operator lets use this service |
| `recent_sign_in_required` | 403 | `DELETE /v1/me` with a token issued more than 5 minutes ago: refresh the session and call again |
| `not_found` | 404 | No such route, or no task with that id in the thread's machine |
| `thread_id_taken` | 409 | `POST /v1/threads` with an `id` another user holds |
| `approval_already_resolved` | 409 | A decision on an approval that already has a different one |
| `thread_not_active` | 409 | Files, diff, tasks, live view, desktop control or a keepalive asked of a thread that is not `active`; a terminal asked of a thread that cannot run; a pause asked of a thread whose machine is still starting |
| `account_deleting` | 409 | Any request but `DELETE /v1/me` while the user's account is being deleted, or with a token issued before a deletion finished |
| `thread_deleting` | 409 | Any change to a thread that is `deleting` |
| `terminal_limit` | 409 | One more terminal or attach than a socket, a thread or a machine may have |
| `desktop_unavailable` | 409 | The thread's sandbox cannot show a desktop, the desktop stopped while its live view was being made, control was asked for the user while the thread has no open live view, or a keepalive was sent while the user does not hold control of an open live view |
| `turn_open` | 409 | `POST …/pause` while a turn runs or a message waits for one: abort the turn first |
| `payload_too_large` | 413 | A message `text` over 128 KiB, or a secret value over 64 KiB |
| `rate_limited` | 429; turn | Too many requests from this user, or from this address without a valid token (`Retry-After` says how long to wait); as a turn error, the model provider's rate limit after retries |
| `internal` | 500 | A fault in the control plane |
| `github_error` | 502 | GitHub did not answer as expected |
| `unavailable` | 503; notice | The control plane cannot serve this now; retry with backoff. As a notice: the thread could not be started or resumed now and will be tried again (`message` says what failed) |
| `daemon_lost` | turn | The sandbox's daemon was gone for 120 seconds, or did not close a turn after an abort |
| `daemon_restarted` | turn | The daemon restarted with the turn open |
| `harness_crashed` | turn | The harness process died during the turn |
| `proxy_unauthorized` | turn | The model proxy refused the sandbox's token |
| `budget_exceeded` | turn; notice | The thread or monthly budget is spent |
| `overloaded` | turn | The model provider was overloaded |
| `usage_limit` | turn | The user's plan reached its usage limit and they have no API key of their own for the provider to go on with; the message says when the plan resets (`https://chatgpt.com/settings/usage` for a ChatGPT plan). Connecting a key lets the next turn go on |
| `model_error` | 502; turn | Any other model failure. As 502: the provider could not be reached to check a key or finish a ChatGPT sign-in |
| `model_retry` | notice | A model call failed and is being retried |
| `model_retry_exhausted` | notice | Retries of a model call ran out |
| `extension_error` | notice | Nanode's harness extension reported an error |
| `extension_notify` | notice | A message from Nanode's harness extension |
| `input_handled` | notice | The harness handled an input without starting a turn |
| `input_refused` | notice | The harness refused an input (`input.cancelled`, reason `refused`) |
| `harness_restarted` | notice | The harness was restarted after it died |
| `model_unchanged` | notice | The harness could not switch to the thread's new model; it runs on the one it had |
| `harness_unavailable` | notice | The agent is not running in this thread's machine: it died three times in five minutes and is not restarted, or the machine could not be made safe to run it in. The message says which |
| `setup_step_failed` | notice | A step of the environment recipe failed after a restore |
| `files_not_restored` | notice | Files a restore deliberately did not bring back (such as `.env` files), named in `message` |
| `restored_older_capsule` | notice | The thread was restored from a capsule older than its latest work |
| `capsule_incomplete` | notice | The thread's latest capsule could not carry everything (the paths are named in `message`); its machine is kept until a complete capsule is saved |
| `capsule_failing` | notice | The thread's work could not be saved; its machine is kept and saving is tried again, less and less often |
| `ci_trigger_limit` | notice | CI failed a fourth time on a branch the thread pushed, after three failures the agent was woken for with no message from the user between them. The agent is not woken again for that branch until the user sends a message (a passing run does not start the count again). The notice comes once |
| `provider_busy` | notice | No machine is free for the thread now: the sandbox provider has none, or the service runs as many as it allows (`message` says which). The thread waits (`waiting_for_slot`) and is started as soon as one is |
| `agent_runs_as_root` | notice | The agent's processes run as root; only the local development provider allows this. Also sent when the provider asked for ports to be closed to the agent, which no rule can do for a root agent |

Close codes are listed under [Closing](#closing).
