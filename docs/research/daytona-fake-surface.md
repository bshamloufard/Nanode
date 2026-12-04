# Fake Daytona server: minimal surface

This file lists the minimal Daytona **v0** surface that a fake HTTP server must implement to test the Nanode `SandboxProvider` adapter. Shapes come from the live v0 specs (https://www.daytona.io/docs/openapi.json, https://www.daytona.io/docs/toolbox-openapi.json) and the v0.190 source. See `daytona.md` for context and caveats.

## Global behaviour

### Hosts

The fake serves two base URLs. Both can be the same listener under different prefixes:

| API | Base URL |
|---|---|
| Main | `{fake}/api` |
| Toolbox | `{fake}/toolbox/{sandboxId}` |

Return `toolboxProxyUrl = "{fake}/toolbox"` on every Sandbox.

### Auth

- Require `Authorization: Bearer <key>` on every request.
- A missing or wrong key returns 401 `{"statusCode":401,"message":"Unauthorized","error":"Unauthorized","path":…,"timestamp":…}`.

### Main API error body

`{"path": "<req path>", "timestamp": "<iso>", "statusCode": N, "error": "<reason phrase>", "message": "<text>"}`

### Toolbox error body

`{"message","path","statusCode","timestamp","method","code","source"}`

### Status codes to emit

| Code | When |
|---|---|
| 400 | Invalid state or bad input |
| 404 | Unknown id or name |
| 409 | `"Sandbox state change in progress"`, whenever the state is transitional and a lifecycle action arrives |
| 422 | Pause or resume on a class that is not `linux-vm` or `windows` |
| 429 | Rate limited |

The 429 body is `{"statusCode":429,"message":"Rate limit exceeded","error":"Too Many Requests"}`, with the header `Retry-After-sandbox-lifecycle: <s>`. Make 429 injectable.

### Clients must accept any 2xx

The live spec says 200 for setters, but the v0.190 code returns 201. Make the status configurable so the adapter is tested against both.

### Fault injection

Each route should be able to return a scripted status, a delay or a dropped connection.

## State model

Each sandbox in the fake holds this state:

```
id, name, snapshot, sandboxClass, labels{}, env{}, user, public, cpu, memory, disk, gpu=0, kvm=false,
target, networkBlockAll, state, desiredState, errorReason, recoverable,
autoStopInterval, autoPauseInterval, autoArchiveInterval, autoDeleteInterval,
createdAt, updatedAt, lastActivityAt, toolboxProxyUrl, previewToken
```

### Transitional states

- A transitional state advances to its target after **N subsequent GETs** of that sandbox (N configurable, default 1), or after a configurable clock tick.
- This exercises the adapter's polling.

| Action | Immediate state | After advance | desiredState |
|---|---|---|---|
| create | `creating` | `started` | started |
| start (from stopped/archived) | `starting` | `started` | started |
| start (from paused) = resume | `resuming` | `started` (processes kept) | started |
| stop | `stopping` | `stopped` (processes cleared, new previewToken) | stopped |
| pause | `pausing` | `paused` | paused |
| delete | `destroying` | `destroyed`, then removed (404) after M further GETs | destroyed |

### Injectable failures

- **create → `error`**, with `errorReason` set and `recoverable:false`.
- **pause → rollback to `started`** (runner failure).
- **Snapshot inactive** → create returns 400 `"Snapshot <name> is inactive"`.

## Main API endpoints

| # | Method & path | Request | Response | State change / errors |
|---|---|---|---|---|
| 1 | `POST /api/sandbox` | `{name?, snapshot, user?, env?, labels?, public?, autoStopInterval?, autoPauseInterval?, autoArchiveInterval?, autoDeleteInterval?, target?, networkBlockAll?, networkAllowList?, domainAllowList?, cpu?, memory?, disk?}` | 200 `Sandbox` (state `creating`) | Snapshot missing or inactive → 400. `snapshot` together with cpu/memory/disk → 400 `"Cannot specify Sandbox resources when using a snapshot"`. More than one network field → 400. `autoPauseInterval > 0` with `autoStopInterval > 0` → 400. Duplicate name → 409 (**unconfirmed** code). `sandboxClass` is copied from the snapshot. |
| 2 | `GET /api/sandbox/{idOrName}` | `?verbose` ignored | 200 `Sandbox` | 404 if unknown. Advances the transitional state. |
| 3 | `GET /api/sandbox` | query: `labels` (URL-encoded JSON object; match by containment), `limit` (default 100, max 200), `cursor`, `states` (repeatable), `includeErroredDeleted` (default false) | 200 `{"items":[Sandbox…],"nextCursor":string\|null}` | Hide `destroyed` and `error` unless `includeErroredDeleted=true`. The cursor is opaque (e.g. base64 of the last id). |
| 4 | `DELETE /api/sandbox/{id}` | — | 200 `Sandbox` (state `destroying`) | 409 if transitional. Allowed from any stable state, including `paused` and `error`. |
| 5 | `POST /api/sandbox/{id}/start` | — | 200 `Sandbox` | `started` → no-op 200. `stopped`/`archived` → `starting`. `paused` → `resuming`. Transitional → 409. `error`/`destroyed` → 400 `"Sandbox is not in valid state"`. |
| 6 | `POST /api/sandbox/{id}/stop` | `?force=bool` | 200 `Sandbox` | From `started` or `paused` → `stopping`. `autoDeleteInterval==0` → `destroying` instead. Other stable states → 400. Transitional → 409. |
| 7 | `POST /api/sandbox/{id}/pause` | — | 200 `Sandbox` (state `pausing`) | Class not `linux-vm`/`windows` → 422 `"Pausing is not supported for this sandbox"`. State ≠ `started` → 400 `"Sandbox must be in started state to pause"`. Transitional → 409. |
| 8 | `PUT /api/sandbox/{id}/labels` | `{"labels":{…}}` | 200 `{"labels":{…}}` | Replaces the whole label set. |
| 9 | `POST /api/sandbox/{id}/autostop/{minutes}` | — | 200 (empty) | Sets `autoStopInterval`. |
| 10 | `POST /api/sandbox/{id}/autopause/{minutes}` | — | 200 (empty) | Sets `autoPauseInterval`. Non-VM class → 400 (**unconfirmed** code). |
| 11 | `POST /api/sandbox/{id}/last-activity` | — | 201 | Updates `lastActivityAt`. |
| 12 | `GET /api/sandbox/{id}/toolbox-proxy-url` | — | 200 `{"url":"{fake}/toolbox"}` | |
| 13 | `GET /api/sandbox/{id}/ports/{port}/preview-url` | — | 200 `{"sandboxId","url":"https://{port}-{id}.preview.fake","token":previewToken}` | 404 if unknown. |
| 14 | `GET /api/sandbox/{id}/ports/{port}/signed-preview-url` | `?expiresInSeconds` (default 60, max 86400; otherwise 400) | 200 `{"sandboxId","port","token","url":"https://{port}-{token}.preview.fake"}` | Records the token and its expiry. |
| 15 | `POST /api/sandbox/{id}/ports/{port}/signed-preview-url/{token}/expire` | — | 200 | Marks the token expired. |
| 16 | `POST /api/sandbox/{id}/network-settings` | `{networkBlockAll?, networkAllowList?, domainAllowList?}` | 200 `Sandbox` | Mutual-exclusion conflict → 400. |
| 17 | `GET /api/snapshots/{idOrName}` | — | 200 `{"id","name","imageName","state","sandboxClass","cpu","mem","disk","gpu","entrypoint","size","errorReason","createdAt","updatedAt","lastUsedAt"}` | 404 if unknown. |
| 18 | `POST /api/snapshots/{id}/activate` | — | 200 Snapshot (state `active`) | |
| 19 | `POST /api/snapshots` (optional) | `{name, imageName, entrypoint?, cpu?, memory?, disk?, sandboxClass?}` | 200 Snapshot (state `pending` → `active` after an advance) | Seed fixtures: `nanode-vm` (linux-vm, active), `nanode-ctr` (container, active), `nanode-old` (linux-vm, inactive). |

### `Sandbox` response fields the adapter reads

`id, name, state, desiredState, sandboxClass, labels, snapshot, errorReason, recoverable, toolboxProxyUrl, createdAt, updatedAt, lastActivityAt, cpu, memory, disk`.

Also include the required fields `env, gpu, kvm, networkBlockAll, organizationId, public, target, user`.

## Toolbox endpoints

All toolbox paths are prefixed with `{fake}/toolbox/{sandboxId}`. Every toolbox call to a sandbox whose state is not `started` should fail with **502 or 409** (the real behaviour is **unconfirmed**; make it configurable). This catches adapters that call the toolbox while the sandbox is paused.

| # | Method & path | Request | Response | Fake behaviour |
|---|---|---|---|---|
| T1 | `POST /process/execute` | `{command, cwd?, envs?, timeout?}` | 200 `{"exitCode":0,"result":"…"}` | Scriptable map from command to (exit, output). 408 on a scripted timeout. |
| T2 | `POST /process/session` | `{"sessionId":"nanode"}` | 201 (no body) | 409 if the session exists. Sessions are cleared on stop, and **kept** on pause/resume. |
| T3 | `GET /process/session/{sid}` | — | 200 `{"sessionId","commands":[{"id","command","exitCode"}]}` | 404 if unknown. |
| T4 | `DELETE /process/session/{sid}` | — | 204 | |
| T5 | `POST /process/session/{sid}/exec` | `{command, runAsync?, async?, suppressInputEcho?}` | runAsync: 202 `{"cmdId":"…"}`; sync: 200 `{"cmdId","exitCode","output","stdout","stderr"}` | Records the command. Optionally the fake "starts a daemon": the test harness can then simulate the daemon dialling the control plane. |
| T6 | `GET /process/session/{sid}/command/{cmdId}` | — | 200 `{"id","command","exitCode":null\|int}` | |
| T7 | `GET /process/session/{sid}/command/{cmdId}/logs` | — | 200 `{"output","stdout","stderr"}` | Skip `?follow=true` (WebSocket) unless it is needed. |
| T8 | `POST /env` | `{set?:{}, unset?:[], unsetValuePrefix?}` | 200 | Stores the env. |
| T9 | `POST /files/upload-v2?path=` | multipart field `file`, or a raw body | 200 `{"name","path","type":"file"}` | Stores the bytes. |
| T10 | `GET /files/download?path=` | — | 200 bytes, or 404 | |
| T11 | `POST /computeruse/start` | — | 200 `{"message":"…","status":{"xvfb":{"running":true,"pid":1,"priority":100,"autoRestart":true},"xfce4":{…},"x11vnc":{…},"novnc":{…}}}` | Sets desktop=on. Cleared on stop; kept across pause. |
| T12 | `POST /computeruse/stop` | — | 200 `{"message","status":{…running:false}}` | |
| T13 | `GET /computeruse/status` | — | 200 `{"status":"active"\|"inactive"}` | The real value set is **unconfirmed**. |
| T14 | `GET /computeruse/screenshot` | `?showCursor` | 200 `{"screenshot":"<base64 png>","cursorPosition":{"x","y"},"sizeBytes":N}` | 400 if the desktop is off (**unconfirmed**). |
| T15 | `POST /computeruse/recordings/start` | `{label?}` | 201 `{"id","fileName","filePath","startTime","status":"recording"}` | |
| T16 | `POST /computeruse/recordings/stop` | `{"id"}` | 200 Recording with `status:"completed"`, `endTime`, `durationSeconds`, `sizeBytes` | 404 if the id is unknown. |
| T17 | `GET /computeruse/recordings/{rid}/download` | — | 200 `Content-Type: video/mp4` bytes | |

## Scenarios the fake should support

1. **Happy path.**
   - create (`nanode-vm`) → poll until started;
   - session create + exec of the daemon (runAsync);
   - pause → poll until paused;
   - start → poll until started; assert that **no** re-exec happens;
   - DELETE → poll until 404.
2. **Wrong class.** Create from `nanode-ctr`. Pause → 422 maps to `Unsupported`.
3. **Inactive snapshot.** Create from `nanode-old` → 400 → the adapter calls `/activate` and retries.
4. **Busy.** Call start during `pausing` → 409. The adapter waits and retries.
5. **Pause rollback.** `pausing` → `started`. The adapter reports the pause as failed.
6. **Stop/start.** The daemon session is gone after stop, so the adapter must re-bootstrap.
7. **Sweep.**
   - Seed 250 sandboxes labelled `nanode=1` plus some unlabelled ones.
   - List with `limit=100` across 3 cursor pages and delete the orphans.
   - The fake must not return unlabelled sandboxes.
8. **Rate limit.** A scripted 429 with `Retry-After-*` leads to a backoff.
9. **Live view.** Signed preview URL for port 6080 after `computeruse/start`. Expire it on thread close.
10. **Auth.** A missing bearer returns 401 on both APIs.
