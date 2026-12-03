# Daytona API research for the Nanode SandboxProvider

Researched 2026-12-03. No API key was used and no authenticated call was made. Facts come from:

- the live Daytona OpenAPI specs;
- the Daytona docs;
- the last open-source tag of `daytonaio/daytona` (v0.190.0);
- the `daytona/clients` repo.

Anything not confirmed from a primary source is marked **unconfirmed**.

## 0. Read this first: there are now two Daytona platforms

| | Daytona v0 (GA) | Daytona v2 (ALPHA, launched 2026-12-01) |
|---|---|---|
| API base | `https://app.daytona.io/api` | `https://api.daytona.com` |
| Docs | https://www.daytona.io/docs | https://www.daytona.com/docs |
| Spec | https://www.daytona.io/docs/openapi.json, https://www.daytona.io/docs/toolbox-openapi.json | `contract/api-openapi.json` in https://github.com/daytona/clients (OpenAPI 3.1) |
| Isolation | `container` (default, shared kernel), `linux-vm`, `windows` | All Linux sandboxes are Firecracker microVMs; classes `linux`, `macos` |
| Pause with memory | `linux-vm` / `windows` only | Only with `persistent: true`; not with volumes |
| Desktop | Needs VNC packages in the image | Built into the runtime, works with any image |

Sources: https://www.daytona.com/changelog/daytona-2-0 and https://www.daytona.io/docs/en/upgrade-to-v2/.

- **Migration advice.** The upgrade guide tells workflows that stop, start, pause or archive to "stay on Daytona v0, because sandbox lifecycle differs on Daytona v2".
- **Shared resources.** One org ID works on both platforms. v0 resources show up in v2's default project, and v2 has `POST /migration/v0/sandboxes/{v0_id}/import`.
- **Repo status.**
  - `github.com/daytonaio/daytona` is unmaintained since June 2026. Its last tag is v0.190.0 (2026-06-23), which holds the open-source API server, daemon and runner. Development moved to a private codebase.
  - SDKs now live in https://github.com/daytona/clients. The v0 line is at v0.234.1 (2026-11-30); the v2 SDK is 2.x.
  - The source-derived facts below are therefore as of v0.190. Where the source and the live spec disagree, the live spec wins.

**Recommendation:**

- Write the Nanode adapter against **v0** now; it is GA and has a lifecycle that matches the plan.
- Keep the `SandboxProvider` trait free of v0 shapes so that a v2 adapter can follow (see §11).
- Sections 1–9 describe v0 unless they say otherwise. §10 summarises v2, and §12 covers E2B.

---

## 1. Sandbox classes and isolation

Sources: https://www.daytona.io/docs/en/sandboxes/, https://www.daytona.io/docs/en/linux-vm/, live `openapi.json` (`SandboxClass`).

### Classes

- **The `SandboxClass` enum** has three values: `container`, `linux-vm` and `windows`. The v0.190 source also had `android`, which is not in the live spec.
- **`container` is the default.** It shares the host kernel.
- **`linux-vm`** has its own kernel, and the hardware enforces the isolation boundary.
- **The class is NOT a field of `CreateSandbox`.** It is a property of the **snapshot** (`CreateSnapshot.sandboxClass`), and a sandbox inherits the class of the snapshot it is created from. To get a VM you create from a VM snapshot.

### Default snapshots (vCPU / RAM GiB / disk GiB)

| Snapshot | Class | Resources |
|---|---|---|
| `daytona-small` / `-medium` / `-large` | container | defaults |
| `daytona-vm-small` | linux-vm | 1 / 1 / 3 |
| `daytona-vm-medium` | linux-vm | 2 / 4 / 8 |
| `daytona-vm-large` | linux-vm | 4 / 8 / 10 |
| `windows-small` / `-medium` / `-large` | windows | — |

### Feature matrix (v0)

| Feature | container | linux-vm |
|---|---|---|
| Pause / resume with memory | no (422) | **yes** |
| Fork, memory ("hot") snapshot | no | yes |
| Archive | yes | no. Stopping a VM moves its filesystem to nearby storage and frees disk quota. |
| Dockerfile / declarative image builds | yes | **no**. A VM snapshot must come from a registry image or from a snapshot of a sandbox. |
| `VNC_RESOLUTION` env | yes | no (fixed resolution) |
| Nested virtualization (`kvm: true`) | — | yes, but needs an org feature flag |

---

## 2. Lifecycle REST API (v0)

### Conventions

**Base and auth**

- Base URL: `https://app.daytona.io/api`.
- Auth header: `Authorization: Bearer <DAYTONA_API_KEY>`.
- `X-Daytona-Organization-ID` is needed only with a JWT, not with an API key.
- `{id}` path parameters accept an ID or a name (`sandboxIdOrName`).

**Status codes**

| Code | When |
|---|---|
| 200 | Most lifecycle calls, including `POST /sandbox` (the controller sets `@HttpCode(200)`) |
| 201 | Some setter endpoints in the v0.190 controller (no `@HttpCode`), although the live spec says 200. **Accept any 2xx.** |
| 400 | Bad request or invalid state |
| 404 | Not found |
| 409 | `"Sandbox state change in progress"` |
| 422 | Pause or resume not supported for the class |
| 429 | Rate limited |

**Error body** (`all-exceptions.filter.ts`):

```json
{"path":"/api/sandbox/abc/pause","timestamp":"2026-12-03T10:00:00.000Z","statusCode":400,"error":"Bad Request","message":"Sandbox must be in started state to pause"}
```

**Rate limits**

- 429 body: `{"statusCode":429,"message":"Rate limit exceeded","error":"Too Many Requests"}`.
- Headers: `X-RateLimit-Limit-{t}`, `X-RateLimit-Remaining-{t}`, `X-RateLimit-Reset-{t}` and `Retry-After-{t}`.
- `{t}` is one of `anonymous`, `authenticated`, `sandbox-create` or `sandbox-lifecycle`.

### Create

```http
POST /api/sandbox
Authorization: Bearer $KEY
Content-Type: application/json

{
  "name": "nanode-th-01HXYZ",
  "snapshot": "nanode-vm-v3",
  "user": "daytona",
  "env": {"NANODE_THREAD_ID": "th_01HXYZ"},
  "labels": {"nanode": "1", "nanode.thread": "th_01HXYZ", "nanode.env": "prod"},
  "public": false,
  "autoStopInterval": 0,
  "autoPauseInterval": 0,
  "autoArchiveInterval": 0,
  "autoDeleteInterval": -1,
  "target": "us"
}
```

The response is `200` with a `Sandbox` object. Example fields:

```json
{
  "id": "4f0c…", "name": "nanode-th-01HXYZ", "organizationId": "…",
  "snapshot": "nanode-vm-v3", "user": "daytona", "env": {…}, "labels": {…},
  "public": false, "networkBlockAll": false, "target": "us",
  "cpu": 2, "gpu": 0, "memory": 4, "disk": 8, "kvm": false,
  "state": "creating", "desiredState": "started",
  "sandboxClass": "linux-vm",
  "errorReason": null, "recoverable": false, "backupState": "None",
  "autoStopInterval": 0, "autoPauseInterval": 0, "autoArchiveInterval": 0, "autoDeleteInterval": -1,
  "autoDestroyAt": null, "createdAt": "…", "updatedAt": "…", "lastActivityAt": "…",
  "daemonVersion": "…", "runnerId": "…",
  "toolboxProxyUrl": "https://proxy.app.daytona.io/toolbox",
  "networkPolicyError": null, "spot": false, "warmPoolId": null
}
```

**Fields**

- **Required in `Sandbox`:** `cpu, disk, env, gpu, id, kvm, labels, memory, name, networkBlockAll, organizationId, public, target, toolboxProxyUrl, user`.
- **All `CreateSandbox` fields (live spec):**
  - identity and config: `name, snapshot, user, env, labels, public`;
  - network: `networkBlockAll, kvm, networkAllowList, domainAllowList, outboundProxyUrl, otelEndpointOverride`;
  - placement and resources: `target, cpu, cpuPerNode, gpu, gpuType[], spot, memory, memoryPerNode, disk, diskPerNode`;
  - lifecycle: `autoStopInterval, autoPauseInterval, autoArchiveInterval, autoDeleteInterval, ttlMinutes, queueTimeout`;
  - other: `volumes[{volumeId,mountPath,subpath}], buildInfo{dockerfileContent,contextHashes}, linkedSandbox, secrets{ENV: vaultSecretName}`.

**Rules**

- Sizing comes from the snapshot. With a `snapshot`, passing `cpu`, `memory`, `disk` or `gpu` returns 400 `"Cannot specify Sandbox resources when using a snapshot"` (controller source).
- Create is asynchronous. The response state is typically `creating` or `pulling_snapshot`, and the SDKs poll `GET /sandbox/{id}` until `started` (or `error` / `build_failed`).
- An inactive or missing snapshot returns 400 (`"Snapshot X is inactive"`).

**Intervals** (all in minutes)

| Field | Meaning |
|---|---|
| `autoStopInterval` | 0 = off. Default 15 for containers. |
| `autoPauseInterval` | 0 = off. Pausable classes default to 60 if neither auto-pause nor auto-stop is set. Mutually exclusive with `autoStopInterval`. Not allowed on ephemeral sandboxes. |
| `autoArchiveInterval` | 0 = the maximum (30 days). |
| `autoDeleteInterval` | -1 = off. 0 = delete on stop (ephemeral). |
| `ttlMinutes` | Wall-clock lifetime. Destroys the sandbox in any state. |

### Get, list, delete

| Method & path | Notes |
|---|---|
| `GET /api/sandbox/{id}?verbose=false` | 200 `Sandbox`, 404 if unknown. Whether a destroyed sandbox returns 404 or `state:"destroyed"` is **unconfirmed**. Treat both as gone. |
| `GET /api/sandbox?labels={"nanode":"1"}&limit=200&cursor=…` | Cursor list; see the parameter list below. |
| `DELETE /api/sandbox/{id}` | 200 `Sandbox`. Soft delete: sets `desiredState:"destroyed"`, then the state goes `destroying` → `destroyed`. 409 if a state change is pending; 400 if the sandbox has active fork children. |

**`GET /api/sandbox` query parameters**

- `labels` is a URL-encoded JSON object, matched by JSON containment.
- Paging: `limit` (default 100, maximum 200) and `cursor`.
- Other filters:
  - `id`, `name`;
  - `states[]`, `snapshots[]`, `regionIds[]`, `sandboxClasses[]`;
  - `includeErroredDeleted` (default false), `includeWarm`;
  - `isPublic`, `isRecoverable`;
  - min/max cpu, memory and disk;
  - `createdAtAfter/Before`, `lastEventAfter/Before`, `autoDestroyAtAfter/Before`.
- Sorting: `sort` = `name|cpu|memoryGib|diskGib|lastActivityAt|createdAt`, and `order` = `asc|desc`.
- The response is `{"items":[SandboxListItem…],"nextCursor":"…"|null}`. The list is documented as "eventually consistent".
- `GET /sandbox/paginated` (page-based paging) is deprecated.

### State actions

| Method & path | Allowed from | Effect / errors |
|---|---|---|
| `POST /api/sandbox/{id}/start` | `stopped`, `archived`, `archiving`, **`paused`**; no-op if `started` | 200 `Sandbox`. Live description: "Starts a stopped or archived sandbox, **or resumes a paused sandbox**". Otherwise 400 `"Sandbox is not in valid state"`, or 409. |
| `POST /api/sandbox/{id}/stop?force=false` | `started`, `paused` | 200. Memory is lost. An ephemeral sandbox (`autoDeleteInterval: 0`) is destroyed instead. |
| `POST /api/sandbox/{id}/pause` | `started` only | 200. State becomes `pausing` with `desiredState: "paused"`, then `paused`. Errors: 400 `"Sandbox must be in started state to pause"`, 409 if pending, 422 `"Pausing is not supported for this sandbox"` for containers. If the runner fails, the state rolls back to `started`. |
| `POST /api/sandbox/{id}/archive` | `stopped`, non-ephemeral | Containers only, per the docs. |
| `POST /api/sandbox/{id}/recover?skipStart=false` | `error` with `recoverable:true` | |
| `POST /api/sandbox/{id}/resize` | | `{"cpu":2,"memory":4,"disk":10}` |
| `POST /api/sandbox/{id}/snapshot` | `started` (needed for memory) | `{"name":"…","includeMemory":false}`. `includeMemory: true` is VM only. |
| `PUT /api/sandbox/{id}/labels` | any | `{"labels":{…}}` replaces the whole set. |
| `POST /api/sandbox/{id}/last-activity` | any | 201. Resets the idle timers. |
| `POST /api/sandbox/{id}/autostop/{min}`, `/autopause/{min}`, `/autoarchive/{min}`, `/autodelete/{min}`, `/ttl/{min}` | | Interval setters. |
| `POST /api/sandbox/{id}/network-settings` | | `{"networkBlockAll":…,"networkAllowList":"…","domainAllowList":"…"}` |
| `POST /api/sandbox/{id}/public/{bool}`, `PUT /api/sandbox/{id}/secrets` | | |

**Resume semantics.** Resume is `POST /start` on a paused sandbox; the states go `resuming` → `started`. The pause and resume path is confirmed in the v0.190 `sandbox.service.ts` as well as the live spec.

**Contradiction in the docs.** The older repo docs (v0.190 `linux-vm.mdx`) said "Pause is handled through the existing stop action". The current API has a separate `/pause`, and stop clears memory.

**Idle timers**

- **What resets them.** Only state changes, toolbox and SDK API calls, preview traffic (but preview traffic does **not** reset auto-pause) and SSH. Background processes and outbound traffic from the sandbox do **not**. Source: https://www.daytona.io/docs/en/sandboxes/ (auto-stop section).
- **Risk.** A Nanode daemon that only holds an outbound WebSocket would be auto-stopped after 15 minutes, which loses memory.
- **Decision.** Create with `autoStopInterval: 0` and `autoPauseInterval: 0`, and let the control plane decide when to pause.

### State machine and the Nanode mapping

`SandboxState` (live spec) has 22 values:

- running and stopped: `started, stopped`;
- transitions: `creating, starting, stopping, restoring, resizing, snapshotting, forking`;
- pause: `pausing, paused, resuming`;
- archive: `archiving, archived`;
- deletion: `destroying, destroyed`;
- snapshot and build: `pulling_snapshot, pending_build, building_snapshot`;
- failure: `error, build_failed, unknown`.

`desiredState` is one of `started, stopped, resized, archived, paused, destroyed`.

| Daytona state | Nanode state | Adapter action |
|---|---|---|
| `started` | **active** | Normal operation. The daemon is connected. |
| `pausing` | active → warm (transitional) | Poll until `paused`. If it rolls back to `started`, the pause failed. |
| `paused` | **warm** | Memory and processes are kept; disk is billed only. On a message, `POST /start`. |
| `resuming` | warm → active (transitional) | Poll until `started`. The daemon's sockets were frozen, so it must redial. |
| `stopping`, `stopped` | **not warm** (an intermediate, "cool") | The filesystem is kept but memory and processes are lost. After `/start` the daemon must be re-exec'd. Nanode should normally go `paused` → destroy, not → stopped. |
| `archiving`, `archived` | n/a (container only) | Not used with VMs. |
| `destroying`, `destroyed`, or 404 | **cold** (the capsule lives in Nanode storage) | Rehydrate means create from the snapshot and restore the capsule. |
| `creating`, `pulling_snapshot`, `starting`, `restoring`, `pending_build`, `building_snapshot` | transitional → active | Poll with backoff, with a deadline. |
| `resizing`, `snapshotting`, `forking` | transitional (stays active afterwards) | Lifecycle calls return 409 until done. |
| `error`, `build_failed`, `unknown` | failed | If `recoverable`, `POST /recover`; else `DELETE` and recreate from the capsule. |

### Pause and resume timings

There is no documented latency for pause or resume (**unconfirmed**). The plan's "about a second" to wake cannot be verified. Measure it in Phase 0.

---

## 3. Toolbox and process API, and how the daemon gets started

Sources: https://www.daytona.io/docs/toolbox-openapi.json (swagger 2.0), https://www.daytona.io/docs/en/process-code-execution/, https://www.daytona.io/docs/en/log-streaming/.

### Base and auth

- Toolbox calls go through a proxy: `{toolboxProxyUrl}/{sandboxId}/{path}`. Daytona Cloud's default is `https://proxy.app.daytona.io/toolbox/{sandboxId}/…`.
- Get the URL from `Sandbox.toolboxProxyUrl`, or from `GET /api/sandbox/{id}/toolbox-proxy-url` (returns `{"url":"…"}`).
- Auth is the same `Authorization: Bearer <API_KEY>`.
- Error body: `{message, path, statusCode, timestamp, method, code, source}`.

### Endpoints Nanode needs

**One-shot command**

```http
POST {tb}/{id}/process/execute
{"command":"uname -a","cwd":"/home/daytona","envs":{"A":"1"},"timeout":10}
→ 200 {"exitCode":0,"result":"Linux …"}      (408 on timeout; timeout in seconds, default 10)
```

**Long-running process: the daemon.** Use a session with `runAsync`:

```http
POST {tb}/{id}/process/session            {"sessionId":"nanode"}           → 201 (no body); 409 if it exists
POST {tb}/{id}/process/session/nanode/exec
     {"command":"NANODE_TOKEN=… exec /opt/nanode/nanoded --cp wss://cp.example/ws","runAsync":true}
                                                                            → 202/200 {"cmdId":"c1"}
GET  {tb}/{id}/process/session/nanode/command/c1                            → {"id":"c1","command":"…","exitCode":null}
GET  {tb}/{id}/process/session/nanode/command/c1/logs                       → {"output":"…","stdout":"…","stderr":"…"}
GET  {tb}/{id}/process/session/nanode/command/c1/logs?follow=true           → WebSocket log stream
POST {tb}/{id}/process/session/nanode/command/c1/input  {"data":"…"}        → 204
GET  {tb}/{id}/process/session                                              → [{"sessionId":"…","commands":[…]}]
DELETE {tb}/{id}/process/session/nanode                                     → 204
```

`exec` also accepts `async` (deprecated alias), `suppressInputEcho`. A synchronous exec response can include `exitCode`, `output`, `stdout` and `stderr`.

**Environment for later processes**

```http
POST {tb}/{id}/env  {"set":{"NANODE_CP_URL":"wss://…"},"unset":[],"unsetValuePrefix":""}
```

**Files**

| Call | Notes |
|---|---|
| `POST /files/upload-v2?path=/opt/nanode/nanoded` | Multipart field `file`, or a raw body. Returns `{name, path, type}`. |
| `GET /files/download?path=` | |
| `GET /files/info?path=` | |
| `POST /files/bulk-upload`, `POST /files/bulk-download` | |
| `DELETE /files?path=&recursive=` | |
| `POST /files/folder?path=&mode=` | |

**Other endpoints:** `/process/pty*`, `/git/*`, `/lsp/*`, `/port`, `/port/{port}/in-use`, `/version`, `/init`, `/system/metrics`, `/process/session/entrypoint` and `/process/session/entrypoint/logs`.

### How a daemon gets started (options)

1. **Snapshot `entrypoint`.**
   - Containers: the Daytona daemon is PID 1. It runs the snapshot's `entrypoint` inside a session called `entrypoint` on every container start (v0.190 `apps/daemon/cmd/daemon/main.go`). Logs are at `GET /process/session/entrypoint/logs`.
   - **For `linux-vm`, whether the entrypoint runs at boot is unconfirmed.** The VM runner is closed source and the docs are silent.
2. **Exec after start (recommended).**
   - After a successful create, and after every `stop` → `start`, the adapter execs the daemon with `runAsync:true` in a named session, passing per-sandbox secrets inline or via `POST /env`.
   - This works the same for every class.
   - To make it idempotent, check `GET /process/session/nanode` first, or let the daemon hold a lock file.
3. **After pause → resume, do NOT re-exec.** Processes survive with memory. The daemon must handle a frozen-then-thawed clock and dead TCP connections, and reconnect.

There is no "init script" field on create. `env` on create sets environment variables only.

---

## 4. Snapshots and images

Sources: https://www.daytona.io/docs/en/snapshots/, https://www.daytona.io/docs/en/linux-vm/, live spec `CreateSnapshot`, `SnapshotDto`.

### Create a snapshot

```http
POST /api/snapshots
{"name":"nanode-vm-v3","imageName":"ghcr.io/nanode/sandbox:2026-12-03","entrypoint":["sleep","infinity"],
 "cpu":2,"memory":4,"disk":8,"gpu":0,"regionId":"us","sandboxClass":"linux-vm"}
→ 200 SnapshotDto {"id","name","imageName","state":"pending","size","entrypoint","cpu","gpu","mem","disk",
                   "ref","regionIds","sandboxClass","errorReason","createdAt","updatedAt","lastUsedAt", …}
```

- `buildInfo{dockerfileContent,contextHashes}` is the declarative build input, for containers only.
- `SnapshotState` is one of `building, pending, pulling, snapshotting, active, inactive, error, build_failed, removing`. Poll `GET /api/snapshots/{idOrName}` until `active`.

### Other snapshot endpoints

| Call | Response |
|---|---|
| `GET /api/snapshots?page=&limit=&name=` | paginated list |
| `GET /api/snapshots/{id}` | 200 |
| `DELETE /api/snapshots/{id}` | 200 |
| `POST /api/snapshots/{id}/activate` | 200 |
| `POST /api/snapshots/{id}/deactivate` | 204 |

### Gotchas

- **Inactivity.** A snapshot unused for 2 weeks becomes `inactive`, and creating from it returns 400 until `/activate` is called. The adapter should activate on that 400 and retry, or run a periodic warm-up job.
- **Architecture.** Images must be linux/amd64.
- **VM snapshots** can only come from (a) a registry image reference or (b) `POST /sandbox/{id}/snapshot` of a running VM. There are no Dockerfile builds. The image must already contain the desktop packages if Nanode wants a desktop (§5).
- **Memory snapshots.** `includeMemory:true` creates a "hot" snapshot. It is VM only and the sandbox must be `started`. It could pre-warm a booted desktop and daemon template, but whether a sandbox created from a memory snapshot resumes processes is not spelled out (**unconfirmed**).

---

## 5. Desktop, computer use, VNC and recording

Sources: https://www.daytona.io/docs/en/computer-use/, https://www.daytona.io/docs/en/vnc-access/, toolbox spec, v0.190 `libs/computer-use/README.md`, `apps/daemon/pkg/recording/start.go`.

### Packages

- Default snapshots, including the `daytona-vm-*` snapshots, contain `xvfb, xfce4, xfce4-terminal, x11vnc, novnc, dbus-x11`.
- A custom image must install them.

### Start and stop the desktop on demand

```http
POST {tb}/{id}/computeruse/start
→ 200 {"message":"Computer use processes started successfully",
       "status":{"xvfb":{"running":true,"pid":…,"priority":…,"autoRestart":true},
                 "xfce4":{…},"x11vnc":{…},"novnc":{…}}}
GET  {tb}/{id}/computeruse/status          → {"status":"active"|…}
GET  {tb}/{id}/computeruse/process-status  → per-process map
POST {tb}/{id}/computeruse/stop
GET/POST {tb}/{id}/computeruse/process/{name}/status|restart|logs|errors
```

### Input, screenshots and accessibility

- Input:
  - mouse: `/computeruse/mouse/{position,move,click,drag,scroll,down,up}`;
  - keyboard: `/computeruse/keyboard/{type,key,hotkey,down,up}`.
- Screenshots:
  - `GET /computeruse/screenshot?showCursor=` returns `{screenshot(base64), cursorPosition, sizeBytes}`;
  - also `/computeruse/screenshot/compressed?format&quality&scale` and region variants.
- Display and accessibility: `/computeruse/display/info`, `/computeruse/display/windows`, `/computeruse/a11y/*`.

### Live view (VNC)

- Ports from the computer-use README: x11vnc on **5901** and noVNC (web) on **6080**.
- In v0 there is no dedicated VNC endpoint. The docs' "VNC access" means opening noVNC through a **preview URL for port 6080** (§6).
- Recommended: use a signed preview URL, `https://6080-{token}.{proxyDomain}/vnc.html`. The `/vnc.html` path is the noVNC default and is **unconfirmed** as Daytona's exact path. The dashboard opens it for you.
- **Linux VM:** fixed resolution, because `VNC_RESOLUTION` is honoured only by containers.

### Recording

```http
POST {tb}/{id}/computeruse/recordings/start  {"label":"turn-42"}
  → 201 Recording{"id","fileName","filePath","startTime","status":"recording","endTime":null,"durationSeconds":null,"sizeBytes":null}
POST {tb}/{id}/computeruse/recordings/stop   {"id":"…"}   → 200 Recording (status "completed")
GET  {tb}/{id}/computeruse/recordings                     → {"recordings":[Recording…]}
GET  {tb}/{id}/computeruse/recordings/{rid}               → Recording
GET  {tb}/{id}/computeruse/recordings/{rid}/download      → video/mp4 bytes
DELETE {tb}/{id}/computeruse/recordings/{rid}
```

- **Codec.** The v0.190 daemon runs `ffmpeg -f x11grab -framerate 30 -i :0 -c:v libx264 -preset ultrafast -pix_fmt yuv420p <file>.mp4`. That is **H.264 in MP4, not MPEG-4 Part 2** (the plan is wrong). The closed-source v0.234 daemon may differ (**unconfirmed**).
- **Storage.** Files are stored in `~/.daytona/recordings` (or `$DAYTONA_RECORDINGS_DIR`), inside the sandbox, so they are lost on destroy. Download them before cold.
- A recordings dashboard is served on port 33333.

---

## 6. Preview URLs

Sources: https://www.daytona.io/docs/en/preview/, live spec.

### Standard preview URL

```http
GET /api/sandbox/{id}/ports/{port}/preview-url
→ 200 {"sandboxId":"…","url":"https://6080-<sandboxId>.proxy.daytona.works","token":"…"}
```

- For a private sandbox, send the token as the header `x-daytona-preview-token: <token>`.
- The token is sandbox-wide and cannot be revoked. It also reaches the toolbox port 2280, so **do not hand it to a browser**.
- It persists across pause/resume and changes on stop/start.
- The exact `proxyDomain` comes back in `url`. Do not hard-code it.

### Signed preview URL (use this for the browser live view)

```http
GET  /api/sandbox/{id}/ports/{port}/signed-preview-url?expiresInSeconds=3600   (default 60, max 86400)
→ 200 {"sandboxId":"…","port":6080,"token":"…","url":"https://6080-<token>.proxy.daytona.works"}
POST /api/sandbox/{id}/ports/{port}/signed-preview-url/{token}/expire            → 200 (revoke)
```

### Other notes

- Browser access shows a warning interstitial. A programmatic client can skip it with the header `X-Daytona-Skip-Preview-Warning: true`.
- Daemon-reserved ports: 2280 (toolbox), 22222 (web terminal), 33333 (recordings).
- SSH: `POST /api/sandbox/{id}/ssh-access?expiresInMinutes=60` returns a token for `ssh <token>@ssh.app.daytona.io`.

---

## 7. Network policy and metadata blocking

Sources: https://www.daytona.io/docs/en/network-limits/, https://github.com/daytonaio/sandbox-network-whitelist.

### Per-sandbox controls

The controls are set on create or via `POST /sandbox/{id}/network-settings`, and are **mutually exclusive** (a conflict returns 400):

- `networkBlockAll: true`;
- `networkAllowList`: a comma-separated list of IPv4 CIDRs, at most 10;
- `domainAllowList`: a comma-separated list of domains, at most 100, with `*.` wildcards.

`outboundProxyUrl` sends egress through your own proxy.

With a domain allowlist, Daytona's egress proxy terminates TLS. The sandbox must trust `/etc/daytona/netleash/ca.crt`, so certificate pinning inside the sandbox will fail.

### Tier restrictions (critical for Nanode)

- **Tier 1 and Tier 2 orgs** get restricted egress that **cannot be overridden**. Only the "essential services" list is reachable: package registries, GitHub, major AI APIs including `*.anthropic.com`, and some hosting platforms such as `*.railway.app` and `*.supabase.co`.
- **Tier 3 and above** have full internet by default and honour custom lists.
- **Consequence:** a Nanode daemon dialling out to a custom control-plane domain is **blocked below Tier 3**, which requires a $500 top-up. On Tier 1/2, the control plane would have to sit on a whitelisted host such as `*.railway.app`. Check the current list before relying on it.

### Cloud metadata

- Whether 169.254.169.254 or other cloud metadata endpoints are blocked is **not documented (unconfirmed)**.
- v0 has no IP denylist primitive (an allowlist only). Nanode cannot "block metadata by default" through the API while still allowing general egress. It would need `networkAllowList`, `domainAllowList` or `outboundProxyUrl`, or an in-guest iptables rule. The in-guest rule is weak, because the agent runs as a sudo-capable user.

---

## 8. Limits and pricing

Sources: https://www.daytona.io/docs/en/limits/, https://www.daytona.io/pricing, https://www.daytona.io/docs/en/billing/.

### Tiers

| Tier | How to get it | vCPU / RAM GiB / disk GiB (org pool) | Requests per minute (general / create / lifecycle) |
|---|---|---|---|
| 1 | Verify email | 10 / 10 / 30 (the same page also says 20 GiB RAM, an inconsistency) | 10k / 300 / 10k |
| 2 | Card + $25 | 100 / 200 / 300 | 20k / 400 / 20k |
| 3 | $500 top-up | 250 / 500 / 2000 | 40k / 500 / 40k |
| 4 | $2000 every 30 days | 500 / 1000 / 5000 | 50k / 600 / 50k |

- Per-sandbox maximum: **4 vCPU / 8 GiB RAM / 10 GiB disk**.
- There is no explicit session or concurrency cap. Concurrency is bounded by the org's vCPU and RAM pool.
- Stopped and paused VMs do not count against the disk quota.

### Pricing

Rates (billed per second):

| Item | Price |
|---|---|
| vCPU | $0.0504 per hour |
| Memory | $0.0162 per GiB-hour |
| Storage | $0.000108 per GiB-hour, after 5 GiB free |
| Windows | $0.0858 per vCPU-hour |
| Free credit | $200 of compute |

- 2 vCPU and 4 GiB costs **$0.1656 per hour** (the plan's $0.166 is correct).
- Whether `linux-vm` costs the same as a container is **unconfirmed**; the pricing page lists one compute line.

What each state is billed for:

| State | Billed for |
|---|---|
| `started`, `creating`, `starting`, `stopping`, `pausing` | full compute |
| `stopped` | disk only |
| `paused` | disk only (memory is not billed) |
| `archived` | free (containers only) |

---

## 9. SDKs and webhooks

### SDKs

- Official SDKs exist for Python, TypeScript, Go, Ruby and Java in https://github.com/daytona/clients.
- **There is no Rust SDK.** Use `reqwest` against the REST API, optionally generating types from `openapi.json` with `progenitor` or `openapi-generator`.
- The Go v0 module moved to `github.com/daytona/clients/sdk-go/pkg/daytona`. The Go v2 module is `go.daytona.com/sdk/v2`.

### Webhooks

Source: https://www.daytona.io/docs/en/webhooks/.

- Webhooks are configured in the dashboard only, through an embedded app portal (`/webhooks/organizations/{orgId}/app-portal-access`). There is no public API to register endpoints.
- Events and payloads:
  - `sandbox.created`: `{event, timestamp, id, organizationId, state, sandboxClass, createdAt}`;
  - `sandbox.state.updated`: `{event, timestamp, id, organizationId, oldState, newState, updatedAt}`;
  - `snapshot.*` and `volume.*` events also exist.
- The signing scheme is **unconfirmed**. The portal looks like Svix, which would mean `svix-id`, `svix-timestamp` and `svix-signature` headers, but that is not documented.
- Nanode should treat webhooks as a hint and keep polling plus the nightly sweep as the source of truth.

---

## 10. Daytona v2 (alpha) summary

Sources: https://www.daytona.com/docs, `daytona/clients/contract/api-openapi.json`.

### Platform

- Base URL: `https://api.daytona.com`.
- Resources are organised into projects.
- All Linux sandboxes are Firecracker microVMs. Classes are `linux` and `macos`.

### Lifecycle

- `POST /sandboxes/{id}/pause` and `POST /sandboxes/{id}/resume` both return **202** `AsyncOperation`; you poll the operation.
- **Persistence.** Stop, start, pause, resume and fork require `persistent: true` on create.
- **Volumes.** A sandbox with volumes cannot pause.
- **Host loss.**
  - State is host-local. If the host dies, the status becomes `lost` and the filesystem and memory are gone.
  - Nanode must treat `lost` like cold, and must never treat warm as durable.
- **Paused sandboxes.** "A paused sandbox accepts no requests, and a request to it does not resume it" — unless the lifecycle policy sets `wake_on_request`.
- **Status enum:** `queued, pending, assigned, booting, running, pausing, paused, stopping, stopped, deleting, deleted, failed, lost`.
- **Lifecycle policy fields:** `timeout_seconds, idle_expiry_seconds, on_timeout, on_idle_timeout, wake_on_request`.

### Network and access

- Network policy: `allow_cidrs, allow_domains, block_all, outbound_proxy`.
- Access tokens: `POST /sandboxes/{id}/access-token` with scopes `toolbox, toolbox:exec, toolbox:fs, toolbox:git, desktop, ssh, sandbox:stop, sandbox:pause, sandbox:delete`. This allows a **browser-safe, desktop-only token**, which v0 lacks.

### Desktop

- The desktop is built into the runtime and works with any image: `desktop: {environment: "xfce"|"gnome", resolution: "1024x768"|"1280x720"|"1920x1080"}`.
- Live view is a WebSocket VNC stream at `wss://{proxyHost}/vnc/{sandboxId}`, authenticated with `Authorization: Bearer` or `?daytona_token=`.

### Errors and billing

- Error envelope: `ErrorBody{code, message, source, trace_id, retry_after_seconds, …}`.
- Billing: stopped and paused sandboxes pay only for disk data and saved memory, as storage.

---

## 11. Implications for the SandboxProvider trait

### Capabilities that differ between providers (make them explicit, not assumed)

1. **Pause/resume naming and shape.**
   - Daytona v0: `pause` plus resume-via-`start`, a synchronous 200 with polling on state.
   - Daytona v2: separate `pause` and `resume` returning 202 plus an operation.
   - E2B: `pause` plus `connect`.
   - The trait should expose `suspend(id) -> Pending` and `resume(id) -> Pending` with a provider-side `wait_until(state)`, and a capability flag `supports_memory_suspend`.
2. **The class is chosen through the image or snapshot, not per call** (Daytona v0). The trait's `create` takes an opaque `template` handle, and each provider's config maps the handle to a VM-class snapshot. The adapter should assert at startup that `GET /snapshots/{name}` has `sandboxClass == "linux-vm"`.
3. **Daemon bootstrap is the adapter's job.** Add a `bootstrap(id, secrets)` step that the control plane calls after `create` and after a stop → start. On Daytona it is a toolbox session exec. It must **not** run after resume.
4. **Live view returns a URL plus a scheme**, not a fixed shape:
   - Daytona v0: an `https` noVNC page (signed preview, port 6080).
   - Daytona v2: a `wss` VNC endpoint plus a token.
   - E2B: an `https` stream URL with an auth key.
   - Return `{kind: NoVncPage | RawVncWebSocket, url, expires_at}`.
5. **Credential scoping.**
   - Daytona v0 has no desktop-only token. The standard preview token reaches the toolbox, so only signed preview URLs may reach a browser.
   - v2 has scoped tokens.
6. **Labels vs metadata.**
   - Daytona v0: `labels` (JSON-containment filter on list).
   - v2: labels within projects.
   - E2B: `metadata` (query filter).
   - The trait exposes `list(selector: map) -> stream` and paginates internally.
7. **Idle policy.** Daytona's auto-stop ignores daemon traffic, so the trait should create with provider auto-timers disabled. Nanode owns the warm and cold clocks.
8. **Warm durability.** v2 can return `lost` from paused, and E2B has paused retention. Warm must always be backed by a capsule so that losing warm degrades to cold.
9. **Async semantics and errors.** Map the provider codes to trait errors:
   - 409 → `Busy` (retry);
   - 422 → `Unsupported`;
   - 400 for an inactive snapshot → `TemplateInactive` (the adapter auto-activates);
   - 429 → `RateLimited{retry_after}`.
10. **Egress.** A network policy capability is needed, plus a check that the org tier permits outbound connections to the control-plane host.

### Plan claims that are wrong or unverifiable

| Plan claim | Finding |
|---|---|
| "Daytona's built-in recorder uses MPEG-4 Part 2" | **Wrong.** H.264 (`libx264`) in MP4, according to the v0.190 daemon source. |
| Warm wake in "about a second" | **Unverifiable.** No documented pause or resume latency. Measure it in Phase 0. |
| "Default class is a shared-kernel container, so the VM class must be chosen explicitly" | Correct, but it is chosen by **snapshot**, not by a create parameter. |
| "Built-in desktop" | v0: only if the image has the VNC packages, which the default `daytona-vm-*` snapshots do. Custom VM images cannot use Dockerfile builds. v2: built in for any image. |
| "Block cloud metadata addresses by default" | **Unconfirmed** whether Daytona blocks metadata. v0 has no denylist primitive. |
| "No session cap" | Correct, but concurrency is bounded by the tier pool (Tier 1 = 10 vCPU, i.e. 5 × 2-vCPU sandboxes). |
| $0.166/h for 2 vCPU / 4 GiB; $200 free; paused bills disk only at $0.000108 per GiB-hour after 5 GiB | Matches the container pricing. VM-class pricing parity is **unconfirmed**. |
| Daemon dials OUT to the control plane | **At risk** on Tier 1/2: egress is restricted to a fixed allowlist. Needs Tier 3, or a control plane on a whitelisted domain. |
| Plan assumes a single Daytona API | Daytona v2 (alpha, 2026-12-01) has a different API and lifecycle, and the open-source repo is unmaintained. Target v0 now and keep the trait neutral. |

### Unconfirmed list (verify in Phase 0 once there is a key)

- whether the VM entrypoint runs on boot;
- the noVNC path (`/vnc.html`);
- metadata blocking;
- VM pricing;
- webhook signing;
- pause and resume latency;
- whether a destroyed sandbox returns 404 or `destroyed`;
- the recorder codec in the current closed-source daemon;
- whether a sandbox created from a memory snapshot keeps its processes.

---

## 12. E2B fallback (brief)

Sources: https://e2b.dev/docs/api-reference, https://e2b.dev/docs/sandbox/persistence, https://github.com/e2b-dev/desktop, https://e2b.dev/docs/billing, https://e2b.dev/pricing.

### API

- **Base and auth.** The API is `https://api.e2b.app`, with the header `X-API-Key: <key>`. The in-sandbox agent `envd` is reached at `https://{port}-{sandboxId}.e2b.app`.
- **Isolation.** Every sandbox is a Firecracker microVM; there is no container class.
- **Create:** `POST /v2/sandboxes` with `{templateID, timeout (s, default 300), cpuCount, memoryMB, autoPause, autoPauseMemory, autoResume, allow_internet_access, network, metadata, envVars}`.
- **Pause with memory:** `POST /sandboxes/{id}/pause` with `{memory:true}`. Memory and processes are kept. It can return 503 when the node is busy, so retry.
- **Resume:** `POST /v2/sandboxes/{id}/connect` with `{timeout}`. It resumes a paused sandbox and only ever extends the TTL. It can return 409 `sandbox_snapshot_guest_agent_unresponsive`.
- **Timeout and retention.**
  - `onTimeout: kill|pause` sets what happens at timeout.
  - `PUT /sandboxes/{id}/paused-retention` sets how long a paused sandbox is kept. Without it, a paused sandbox is kept indefinitely.
- **List and kill.**
  - `GET /v2/sandboxes?state=running,paused&metadata=user%3Dabc` lists by state and metadata.
  - `DELETE /sandboxes/{id}` kills a sandbox.
- **Daemon start.** Set a template start command, or exec through envd (SDK `commands.run(..., background=True)`).

### Desktop and live view

- The `desktop` template (SDK `@e2b/desktop` / `e2b_desktop`) provides it.
- `stream.start({requireAuth:true})`, then `stream.getUrl({authKey, viewOnly})`, gives an https noVNC URL.
- Only one stream at a time.
- The raw REST shape of the stream is SDK-internal (**unconfirmed**).

### Limits and price

**Plans**

| Plan | Price | Concurrent running sandboxes | Max continuous run (reset by pause) |
|---|---|---|---|
| Hobby | free, with $100 one-time credit | 10–20 (E2B pages disagree) | 1 h |
| Pro | $150 per month | 100, up to 1,100 with add-ons | 24 h |

- **Billing:** $0.0504 per vCPU-hour plus $0.0162 per GiB-hour, while running only.
- **Paused sandboxes** are not billed for compute and don't count against concurrency. Disk is included in the plan.
- **Per-sandbox maximum:** 8 vCPU / 8 GiB.

### Differences from Daytona

- E2B's resume is `connect`, not `start`.
- E2B's free tier has no egress allowlist restriction.
- E2B's run cap is 1 h or 24 h.
- E2B's paid tier has a fixed monthly fee.
