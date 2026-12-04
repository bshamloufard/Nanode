# Sandbox provider

The control plane reaches a sandbox vendor only through this interface. A
provider is a Rust type that implements the `SandboxProvider` trait in
`crates/nanode-sandbox`. Swapping vendors means writing one adapter; nothing
else in Nanode names a vendor.

The interface is deliberately small. A provider supplies a machine, a way to
start the daemon in it, and a way to pause it. Everything Nanode does inside
the machine goes through the daemon, which is the same on every provider.

## What a provider must do

| Operation | Contract |
|---|---|
| `capabilities()` | What this provider can do (below). |
| `create(spec)` | Create a machine from `spec.image` in size class `spec.size` (and `spec.region` when given), carrying `spec.labels`, with the vendor's own timers off. It makes the machine and nothing else: it does not start the daemon. **Idempotent on `spec.key`**: called again with the same key, it returns the machine it made the first time. Where the vendor enforces unique names, the key is the machine's name; where it does not, the adapter lists by the `nanode-key` label before creating. Returns when the machine is `Running`; a key whose machine exists and is not running (paused, stopped) is `Fatal`, because bringing a machine back is `resume`'s job. |
| `start_daemon(ref, boot)` | Write `boot` to the boot file and start the daemon as a background process that outlives the call (see [Boot file](#boot-file)). Idempotent: if the daemon is already running it only writes the file. |
| `get(ref)` | The machine's current `SandboxInfo`, or `NotFound` when the vendor no longer knows it or reports it destroyed. |
| `pause(ref)` | Stop paying for compute while keeping the disk. Returns `PauseKind::Memory` when processes survive, or `PauseKind::Disk` when only the filesystem does. Idempotent; on a machine already stopped it changes nothing and returns `Disk`. |
| `resume(ref, boot)` | Bring a paused or stopped machine back, and always deliver a fresh boot file. Returns `ResumeOutcome::Memory` when the processes survived (the running daemon reconnects by itself and finds the file if it needs it), or `ResumeOutcome::Restarted` when the machine booted afresh and the adapter started the daemon again with `start_daemon`. A machine that is gone is `NotFound`. Idempotent: on a machine already running it writes the file, starts the daemon if it is not running, and reports `Restarted` if it had to. |
| `destroy(ref)` | Delete the machine and its disk. Idempotent: destroying something already gone succeeds. |
| `list(labels)` | Every machine the provider holds that carries all the given labels, in any state. The adapter pages through the vendor's list itself. Used by the sweep and by `create`'s idempotency where names are not unique. |
| `exec(ref, spec)` | Run one program (`argv`, no shell) as `spec.user` with a timeout, and return its exit code and output. A program that runs past its timeout is killed and reported with exit code 124; one that cannot be started is reported with 127 (not found) or 126 (not executable). **Never resumes a machine**: on a machine that is not `Running` it fails with `Fatal` and changes nothing. Used to bootstrap, to diagnose and by the provider check, never for agent work. |
| `expose_port(ref, port, ttl)` | A URL at which that one port inside the machine can be reached from the internet, expiring no later than `ttl` from now. The URL must be scoped to that port; an adapter never hands out a credential that reaches anything else in the machine. A port below 1024, or one in `capabilities().reserved_ports` (where the vendor's own agents listen), is refused with `Fatal`; a caller told which port to expose by what runs in the machine checks `may_expose` before asking. |
| `revoke_port(ref, exposed)` | Make an exposed URL stop working before it expires. Idempotent. |

## Types

```rust
#[async_trait]
pub trait SandboxProvider: Send + Sync {
    fn capabilities(&self) -> &Capabilities;
    async fn create(&self, spec: &SandboxSpec) -> Result<SandboxRef, ProviderError>;
    async fn start_daemon(&self, sandbox: &SandboxRef, boot: &BootFile) -> Result<(), ProviderError>;
    async fn get(&self, sandbox: &SandboxRef) -> Result<SandboxInfo, ProviderError>;
    async fn pause(&self, sandbox: &SandboxRef) -> Result<PauseKind, ProviderError>;
    async fn resume(&self, sandbox: &SandboxRef, boot: &BootFile) -> Result<ResumeOutcome, ProviderError>;
    async fn destroy(&self, sandbox: &SandboxRef) -> Result<(), ProviderError>;
    async fn list(&self, labels: &BTreeMap<String, String>) -> Result<Vec<SandboxInfo>, ProviderError>;
    async fn exec(&self, sandbox: &SandboxRef, spec: &ExecSpec) -> Result<ExecOutput, ProviderError>;
    async fn expose_port(&self, sandbox: &SandboxRef, port: u16, ttl: Duration) -> Result<ExposedPort, ProviderError>;
    async fn revoke_port(&self, sandbox: &SandboxRef, exposed: &ExposedPort) -> Result<(), ProviderError>;
}

pub struct SandboxSpec {
    pub key: String,                 // idempotency key: "nanode-{thread_id}-{generation}"
    pub image: String,               // opaque template handle; the adapter's configuration maps it to a snapshot or image
    pub size: String,                // name of one of capabilities().sizes
    pub region: Option<String>,      // one of capabilities().regions; None lets the vendor choose
    pub labels: BTreeMap<String, String>,   // always nanode=1, nanode-thread, nanode-generation, nanode-key, nanode-env
}

pub struct BootFile {                // written as JSON to BOOT_FILE_PATH, mode 0600
    pub control_url: Url,            // where the daemon dials
    pub boot_token: String,          // single-use, short-lived
    pub thread_id: Uuid,
}

pub const BOOT_FILE_PATH: &str = "/run/nanode/boot.json";   // on tmpfs; the daemon runs as `nanoded --boot-file <path>`

pub struct SandboxRef {
    pub provider: String,            // "daytona", "local", …
    pub id: String,                  // the provider's own identifier
}

pub struct SandboxInfo {
    pub sandbox: SandboxRef,
    pub state: SandboxState,
    pub labels: BTreeMap<String, String>,
    pub created_at: Option<DateTime<Utc>>,
}

pub enum SandboxState {
    Starting,                        // being created, started or resumed
    Running,
    Pausing,
    Paused,                          // compute stopped; memory kept or not, per PauseKind
    Stopped,                         // compute stopped and memory lost; the disk is kept
    Destroying,
    Lost,                            // the vendor lost the machine; nothing on it can be recovered
    Error { recoverable: bool },
    Unknown,
}

pub enum PauseKind { Memory, Disk }

pub enum ResumeOutcome { Memory, Restarted }

pub struct ExecSpec {
    pub argv: Vec<String>,
    pub user: Option<String>,        // None: the image's default user
    pub timeout: Duration,
}

pub struct ExecOutput {
    pub exit_code: i32,
    pub output: Vec<u8>,             // stdout and stderr together, at most 1 MiB
    pub truncated: bool,
}

pub struct ExposedPort {
    pub url: Url,
    pub expires_at: DateTime<Utc>,
    pub handle: String,              // what revoke_port needs; opaque to the caller
}

pub struct Capabilities {
    pub pause: Option<PauseKind>,    // None: cannot pause at all; warm is skipped and threads go active → cold
    pub isolation: Isolation,        // Vm (own kernel), Container (shared kernel), Process (local development only)
    pub live_view_kind: Option<LiveViewKind>,   // what expose_port of the desktop's web port yields; None: no live view
    pub blocks_metadata: bool,
    pub sizes: Vec<SizeClass>,
    pub regions: Vec<String>,        // empty: no choice of region
    pub pool: Option<ResourcePool>,  // the account's total resources, where the vendor bounds concurrency that way
    pub rates: Rates,
    pub max_run: Option<Duration>,   // the longest a machine may run before the vendor stops it; None: no cap
    pub reserved_ports: Vec<u16>,    // ports expose_port refuses besides those below 1024
}

pub enum LiveViewKind { NoVncPage, VncWebSocket }

pub struct SizeClass { pub name: String, pub vcpus: u32, pub memory_mib: u32, pub disk_gib: u32 }

pub struct ResourcePool { pub vcpus: u32, pub memory_mib: u64, pub disk_gib: u32 }

pub struct Rates {                   // per state, per resource, for metering
    pub running: ResourceRates,
    pub paused: ResourceRates,
    pub stopped: ResourceRates,
}

pub struct ResourceRates {
    pub vcpu_hour_usd_micros: u64,
    pub memory_gib_hour_usd_micros: u64,
    pub disk_gib_hour_usd_micros: u64,
}

pub enum ProviderError {
    Transient { retry_after: Option<Duration> },   // timeouts, 5xx, busy, rate limits: retry with backoff
    NotFound,                        // the machine is gone
    Capacity,                        // quota or resource pool exhausted: the thread waits
    Unsupported,                     // the provider cannot do this at all
    Fatal { message: String },       // anything else: do not retry
}
```

`LiveViewKind` maps to the client protocol's `kind`: `NoVncPage` is
`novnc_page`, `VncWebSocket` is `vnc_websocket`. The daemon's desktop serves
both on one port (daemon-protocol.md, `desktop.start`); the provider decides
which of the two its exposed URL reaches.

## Boot file

The daemon runs as root inside the machine: it starts the desktop, manages
terminals and writes the capsule. The harness and the agent's tools run as
the unprivileged agent user. The boot file and the session-token file are
root-only.

So an image has two users besides root, and they are not the same one
(decision 0015). The **adapter's user** is the one the vendor's control
channel runs commands as; it may use `sudo` without a password, and only
the adapter ever acts as it. The **agent user** cannot use `sudo`; the
image names it in the root-owned file `/etc/nanode/agent-user`, which is
where the daemon learns it. An `exec` with `user` set runs as that user.

The boot token is never put in the create environment, in labels or on a
command line, where vendors log and display them. `start_daemon` and
`resume` write `BootFile` as JSON to `BOOT_FILE_PATH`, with mode 0600 and
owned by root, which the daemon runs as, in root's 0700 `/run/nanode`, on
a tmpfs (the image does not mount one; where `/run/nanode` is not on a
tmpfs, the adapter mounts one there as root, and says so in a warning when
it cannot), and `start_daemon` then runs
`nanoded --boot-file /run/nanode/boot.json`. No user but root may be able
to read the file at any moment, nor any copy of it on its way there: an
adapter whose vendor channel runs as a user other than root stages it
where only that user can read it and has root install it (Daytona's row
below). The daemon reads the file,
deletes it, and scrubs its own environment before it starts anything
(daemon-protocol.md, Boot file). On the local provider, which has no
isolation, the path is inside the machine's temporary directory and the
daemon, the file and every program belong to the user running the provider.

## Rules for adapters

- **No hidden state.** An adapter holds configuration and an HTTP client.
  Everything it needs to act on a machine is in `SandboxRef` or can be found
  from the labels. The control plane can restart at any time.
- **The row comes first.** The control plane writes the `sandboxes` row,
  with `key` and `generation`, before it calls `create`, and records the
  returned `SandboxRef` after. A control plane that died in between finds the
  machine again through `create`'s idempotency.
- **Errors say whether to retry.** Every error is one of `ProviderError`.
  The caller retries `Transient` with backoff (honouring `retry_after`),
  treats `NotFound` as gone, makes the thread wait on `Capacity`, and stops
  on `Unsupported` and `Fatal`.
- **Operations finish before they return.** Vendors differ: some answer at
  once and expect polling, some return an operation handle. The adapter
  hides that and returns when the machine has reached the requested state
  or the deadline has passed.
- **Nanode owns the clocks.** The adapter turns off the vendor's own
  auto-stop, auto-pause and auto-delete timers at create (a timer the
  vendor cannot turn off is set to its longest, and the adapter's section
  says so). Idle and age are
  decided by the control plane alone. A vendor that caps run time regardless
  reports it in `max_run`. No adapter here reports a cap; until one does
  the control plane only logs the value at startup, and a machine its
  vendor stops is handled like any lost daemon. Daytona may have one: its
  v0 API (the generated client `@daytonaio/api-client` 0.234.3) describes
  `ttlMinutes` as "Subject to the maximum sandbox lifespan configured for
  the organization region and sandbox class, in which case it also
  defaults to that maximum and cannot be disabled". The Daytona adapter reports `max_run: None` and does not read
  the sandbox's `autoDestroyAt`, so such a maximum would go unnoticed until
  a real sandbox is checked for it.
- **Warm can be lost.** A vendor may drop a paused machine. `resume` on a
  machine that is gone returns `NotFound`, and the control plane falls back
  to a cold restore. A thread is never warm without a committed capsule.
- **Timeouts.** Every call has a deadline. `create` and `resume` return when
  the machine is running, not when the daemon has connected; the control
  plane waits for the daemon separately.
- **Isolation is explicit.** An adapter that can produce more than one
  isolation class creates the strongest one, unless its configuration
  names a weaker one (Daytona's `DAYTONA_SANDBOX_CLASS=container`,
  decision 0021), and reports what it creates in `capabilities()`. It
  never mixes classes. The control plane refuses to start with a provider whose
  isolation is `Process` unless `NANODE_ALLOW_INSECURE_LOCAL_PROVIDER=1`.
- **Network policy.** Nothing in a machine may reach a cloud metadata
  service, which hands out the host account's credentials. Where the
  provider allows it, the adapter blocks those addresses at create. Where
  it does not, `capabilities().blocks_metadata` is false and the adapter
  starts the daemon with `NANODE_FIREWALL=metadata`: the daemon then adds
  rules, before anything of the agent runs, that refuse every outgoing
  packet to these addresses for every user, root included, and reads them
  back. If it cannot (no tool, no permission, a setting it does not
  know), it does not start the agent, and the thread gets a
  `harness_unavailable` notice that says why. A second-best measure: an
  agent the owner has given root can remove the rules. The addresses, not
  whole ranges, so link-local services a machine needs keep working:

  | Address | Whose |
  |---|---|
  | `169.254.169.254` | AWS, Google Cloud, Azure, DigitalOcean, Oracle, OpenStack |
  | `169.254.170.2`, `169.254.170.23` | AWS container and pod credentials |
  | `100.100.100.200` | Alibaba Cloud |
  | `fd00:ec2::254`, `fd00:ec2::23` | AWS over IPv6 |
  | `fd20:ce::254` | Google Cloud over IPv6 |
  | `fd00:c1::a9fe:a9fe` | Oracle over IPv6 |

  Azure's `168.63.129.16` is left open: it is that platform's resolver
  and DHCP server, and its credentials are served at `169.254.169.254`.
  The local provider never asks for the rules: its machines are processes
  on the operator's own computer.
- **The provider's own services in the machine are closed to the agent.**
  Where the provider runs services of its own inside the machine that
  take commands from anyone who reaches them, the adapter also starts the
  daemon with `NANODE_FIREWALL_CLOSED_PORTS` set to those TCP ports,
  separated by commas. The daemon then adds a rule, with the others and
  before anything of the agent runs, that refuses every connection the
  agent's user makes to those ports, on every address, loopback and the
  machine's own included; root and the provider's own user still reach
  them. A value it cannot read, or a rule it cannot add and read back,
  keeps the agent from running, as for the metadata rules. When the agent
  runs as root (`NANODE_ALLOW_ROOT_AGENT=1`) no rule can hold against it:
  the daemon adds none and says so in an `agent_runs_as_root` warning
  notice. The local provider never sets it. The same ports are never
  shown in a live view. Two limits of the rule: it names ports, not
  addresses, so the agent cannot reach those ports on any other host
  either (an SSH server on 22222, say); and it closes the agent's own
  connections to those ports, not another route to the same services
  that the provider may offer from outside the machine. The daemon reads
  its rules again every 30 seconds while it runs; when they are gone and
  cannot be put back it stops the agent and its terminals.
- **The image decides the isolation class** on vendors where that is how it
  works. The adapter checks at startup that the configured template yields
  the isolation it reports, and refuses to start otherwise.
- **Labels.** Every machine is labelled so `list` can find it and a human can
  tell what it is in the vendor's console. Labels never hold a secret.

## Providers

| Name | Isolation | Pause | Used for |
|---|---|---|---|
| `daytona` | VM (class `linux-vm`, the default) or Container (`DAYTONA_SANDBOX_CLASS=container`) | Memory for a VM; Disk for a container, which is stopped | Production default. Daytona v0, below. |
| `local` | Process | Memory | Development and tests. Runs the daemon as a child process, in a session of its own, in a temporary directory. No isolation whatsoever. |

**Local.** A machine is a process group led by a placeholder, which every
`exec` joins, and one session per daemon started in it (with util-linux
`setsid`; without it the daemon joins the machine's group as before). The
daemon puts the agent, the desktop, the browser and the recorder in
process groups of their own, and all of them stay in its session. `pause`
sends `SIGSTOP` to every process of the group and of those sessions,
`resume` sends `SIGCONT`, and `destroy` and a forced stop send `SIGKILL`,
so the daemon, the harness and everything they started stop, continue and
end together. A program that makes a session of its own leaves the
machine: nothing Nanode starts does. `exec` runs the program in the
machine's directory, as the user running the provider whatever `spec.user`
says. `expose_port` starts a small proxy on a loopback port of its own
and returns `http://127.0.0.1:<proxy port>/<token>/`: only requests whose
path starts with the random token are passed on, to that one port of the
machine and nowhere else, without cookies or credentials. `revoke_port`
and the expiry close the proxy and cut its open connections. Each
exposure has its own port, so two are two browser origins. A fault mode, set in the provider's
configuration (`lose_paused`), kills and removes a machine when it is
paused, so `get` and `resume` report `NotFound`: the warm-is-lost path can
be tested without a vendor.

### Daytona v0

Facts from `docs/research/daytona.md`. Sizing comes from the snapshot, so
the adapter's configuration maps each (`image`, `size`) pair to a snapshot,
and checks at startup that each is of the class `DAYTONA_SANDBOX_CLASS`
names: `linux-vm` (the default) or `container` (decision 0021). A snapshot
of the other class stops the start; the message names the class found and
the class asked for. The class decides the capabilities: `linux-vm` is
`Isolation::Vm` with a `Memory` pause, `container` is
`Isolation::Container` with a `Disk` pause. A container shares the host's
kernel: a fault in that kernel or in Daytona's container runtime is a way
out of the sandbox that a VM does not offer. Any other value of the
setting stops the start with a message naming the two.

| Operation | Daytona v0 |
|---|---|
| `create` | `POST /api/sandbox` with `name` = `spec.key`, the snapshot, `labels`, `autoStopInterval: 0`, `autoDeleteInterval: -1`, `target` = region, and for a VM `autoPauseInterval: 0`, for a container `autoArchiveInterval: 0` (each class is sent only the timer it has); then poll `GET /api/sandbox/{name}` until `started`. A name already taken is answered by fetching that sandbox. |
| `start_daemon` | The toolbox's file API acts as the sandbox's user (`daytona`), not root, so the boot file takes three toolbox calls, the same whether that user is root or not: (1) `POST /process/execute` as that user, `mkdir -m 0700 /dev/shm/nanode-boot.<random>` (or under `/tmp` when that fails): a directory only it can enter, made before anything is in it; (2) `POST /files/upload-v2` of the boot file into it; (3) `POST /process/execute` of `sudo -n sh -c '<script>'` (no `sudo` when the user is root), where the script, which holds paths only, refuses a `/run/nanode` that is a symlink or not a directory, makes it root's and 0700, mounts a tmpfs there (`size=1m,mode=0700,nosuid,nodev,noexec`) when it is not on one (emptying it first), copies the staged file in under a temporary name with umask 077, gives it to root, renames it onto `boot.json` (so the daemon never reads half a file), and removes the staging directory on every exit. A failed step removes the staging directory too. Then `POST /process/session` (`nanode`) and `POST /process/session/nanode/exec` with `runAsync: true` running `/usr/bin/env NANODE_FIREWALL=metadata NANODE_FIREWALL_CLOSED_PORTS=2280,22220,22222,33333 /opt/nanode/bin/nanoded --boot-file /run/nanode/boot.json` as root (through `sudo -n` when the toolbox's user is not root). The ports are Daytona's own daemon in the machine (toolbox 2280, SSH 22220, web terminal 22222, recording dashboard 33333), which by its published source (v0.190) listens on every address and does not authenticate callers inside the machine. Daytona's documentation (its preview and custom preview proxy pages) lists only 2280, 22222 and 33333; 22220 comes from the source alone, and closing it to the agent user costs nothing. Whether the hosted service uses these ports, and whether they answer unauthenticated callers inside the machine, is to be confirmed on a real sandbox. A session that already runs the daemon is left alone. A 404 from a toolbox file call is `NotFound` only when the sandbox itself is gone; otherwise `Fatal`. |
| `pause` | VM: `POST /api/sandbox/{id}/pause`, poll until `paused`. `Memory`. A rollback to `started` is `Transient`. Container: Daytona's `pause` is never called (it is for VMs only); `POST /api/sandbox/{id}/stop`, poll until `stopped`. `Disk`. Either class: a sandbox found `stopped` or `archived` is left as it is, `Disk`. |
| `resume` | `POST /api/sandbox/{id}/start` (the toolbox does not answer while the sandbox is paused), poll until `started`, then upload a fresh boot file. From `paused`: `Memory`. From `stopped` or `archived` (a container's pause, or a VM stopped by anyone): `start_daemon`, `Restarted`. |
| `destroy` | `DELETE /api/sandbox/{id}`, poll until `destroyed` or 404. |
| `list` | `GET /api/sandbox?labels=<json>&limit=200&includeErroredDeleted=true`, following `nextCursor`, so the sweep also sees machines in `error`. |
| `exec` | Toolbox `POST /process/execute` with the argv shell-quoted into `command`, run through `sudo -u <user>` when `user` is set, `timeout` in seconds. Daytona answers a timeout with 408, which the adapter reports as exit code 124; the exit code of a program that cannot be started is whatever Daytona reports. |
| `expose_port` | `GET /api/sandbox/{id}/ports/{port}/signed-preview-url?expiresInSeconds=<ttl>`. Never the standard preview token, which reaches the toolbox. The `handle` holds the port and the URL's token, which is what `revoke_port` needs. `live_view_kind` is `NoVncPage`. |
| `revoke_port` | `POST /api/sandbox/{id}/ports/{port}/signed-preview-url/{token}/expire`. |

`autoArchiveInterval` cannot be turned off; it applies to stopped containers
only and does not affect VMs. Daytona's documentation: "Zero does not
disable auto-archive or auto-delete: auto-archive set to zero uses the
maximum interval of 30 days" (Linux sandboxes page, Timeouts). So there is
no value that means "never" for a container: the adapter sends `0` (30
days, the longest), and a container left stopped that long is archived by
Daytona. Archiving moves its filesystem to object storage; `start` restores
it (Daytona's persistence page), so `resume` handles `archived` like
`stopped`, only slower. The timers check (provider check, step 3) wants a
container's `autoArchiveInterval` at that maximum. Nanode archives a
thread's machine itself long before (`warm_to_cold_secs`, three days by
default), so Daytona's archive should never be reached.

**Seen on a real account, 2026-12-04.** Plain HTTP calls to the API (no
Nanode code), on two container sandboxes made from Daytona's
`daytona-small` snapshot and deleted afterwards:

- `GET /api/snapshots/daytona-small`: `sandboxClass: "container"`, 1 vCPU,
  1 GiB, 3 GiB.
- A create of a container with `autoPauseInterval: 0` is accepted (200);
  the sandbox reads back `autoPauseInterval: 0`. A container created
  without the field also reads back `autoPauseInterval: 0`. A create with
  `autoArchiveInterval: 0` reads back `43200`; without it, `10080`.
- `POST /sandbox/{id}/pause` on a started container: 422 "Pausing is not
  supported for this sandbox"; on a stopped one: 400 "Sandbox must be in
  started state to pause" (the state is checked before the class).
- `POST /sandbox/{id}/autoarchive/{n}`: `-1` is 400 "Auto-archive interval
  must be non-negative"; `0` reads back `43200`; `50000` is accepted and
  reads back `43200`.
- `autoDeleteInterval: 0` at create makes the sandbox ephemeral: a later
  `POST /sandbox/{id}/autodelete/-1` is 400 "Ephemeral sandboxes cannot be
  made persistent; ephemeral is fixed at creation". The adapter sends `-1`
  at create.
- `POST /sandbox/{id}/stop` on a started container: 200 with
  `state: "stopping"`, then `stopped` within 2 seconds; a second stop is
  400 "Sandbox is not in a stoppable state". While stopped the toolbox
  answers `process/execute` with 400, code `SANDBOX_NOT_RUNNING` ("Is the
  Sandbox started?"). The sandbox still reports its `toolboxProxyUrl`.
- `POST /sandbox/{id}/start` on a stopped container: 200, `started` at
  once. A file written before the stop was there; a background process
  started before it was not.
- Inside, the toolbox ran commands as `daytona` (uid 1001), and
  `/proc/sys/kernel/random/boot_id` did not change across the stop and
  start (the host's kernel). `/run` is not a tmpfs on that image.

**Seen on a real account, 2026-12-04, later**, on containers made from
Nanode's image (snapshot `nanode-ctr-ce322032d63c`, toolbox daemon
version 0.238.0), first with plain HTTP calls and then through the
adapter itself (`crates/nanode-sandbox/tests/daytona_real.rs`):

- **The file API acts as the sandbox's user**, `daytona` (uid 1000), not
  root, like `process/execute`. As that user: `POST /files/folder` of
  `/run/nanode` is 400 `bad request: mkdir /run/nanode: permission denied`
  (the error the first real thread failed with); `upload-v2` into `/run`
  is 400 `bad request: open /run/probe-up.txt: permission denied`; a file
  it uploads is `daytona`'s, mode 0644; `POST /files/permissions` with
  `owner=root` on its own file is 403, code `FILE_ACCESS_DENIED`,
  `failed to change ownership for … : chown …: operation not permitted`,
  **and the mode in the same call was applied anyway** (the mode is set
  before the owner); a mode change of a root file is 403 `failed to
  change mode …: operation not permitted`; a missing path is 404, code
  `FILE_NOT_FOUND`, `stat …: no such file or directory`; `files/move`
  into `/run` is 400 `bad request: failed to move file: open …:
  permission denied`; `DELETE /files` of a root file is 400 `bad request:
  remove …: permission denied`; a download of `/etc/shadow` is 403 `open
  /etc/shadow: permission denied`. Toolbox errors carry `statusCode`,
  `message`, `source: "DAYTONA_DAEMON"`, `code`, `path` and `method`.
- `process/execute` runs the command through a shell as `daytona`:
  `$HOME` unquoted is expanded, `'$HOME'` is not, `;` and pipes work.
  `sudo -n` works; under it `HOME=/root`, `PATH` is sudo's secure path,
  and everything else of the caller's environment is gone.
- `/run` is root's, 0755, on the container's overlay disk; `/dev/shm` is
  a tmpfs (64 MiB, 1777, `nosuid,nodev,noexec`); `/tmp` is on the disk,
  1777. Root, in a user namespace (uid 0 is a high host uid), can mount a
  tmpfs at `/run/nanode`; the mount is gone after a stop and start, and
  the adapter mounts it again.
- The adapter's boot file: `/run/nanode` `root:root 700`, a tmpfs;
  `boot.json` `root:root 600`; no staging directory or temporary copy
  left; `cat` and `ls` as `agent` and as `daytona` refused; a search of
  the whole disk for the token as root found it in `boot.json` alone, and
  as `agent` nowhere.
- Daytona keeps a session command's output in
  `/home/daytona/.daytona/sessions/<session>/<command>/output.log`, mode
  0644 in `daytona`'s 0750 home, so `agent` cannot read the daemon's
  output. Daytona's own request log, `/tmp/daytona-daemon.log`, is 0644
  and readable by `agent`: it has every toolbox request's method, path
  and query string and the caller's address, not the bodies (the boot
  file and command lines are in bodies).
- The daemon, started by the adapter: switched the agent to `agent` (uid
  1001), loaded and read back its firewall (`agent` is refused on
  127.0.0.1:2280), read and deleted the boot file, dialled the control
  plane and sent `hello`. After a stop and a start through `pause` and
  `resume` (`Disk`, then `Restarted`) it did the same again with a fresh
  file.

State mapping:

| Daytona state | `SandboxState` |
|---|---|
| `creating`, `pulling_snapshot`, `pending_build`, `building_snapshot`, `starting`, `restoring`, `resuming` | `Starting` |
| `started`, `resizing`, `snapshotting`, `forking` | `Running` |
| `pausing` | `Pausing` |
| `paused` | `Paused` |
| `stopping`, `stopped`, `archiving`, `archived` | `Stopped` |
| `destroying` | `Destroying` |
| `destroyed`, or 404 | `get` returns `NotFound` |
| `error`, `build_failed` | `Error { recoverable }` from the sandbox's `recoverable` |
| `unknown`, or a state not listed | `Unknown` |

Daytona v0 has no state that maps to `Lost`.

Error mapping:

| Daytona answer | `ProviderError` |
|---|---|
| 409 (state change in progress) | `Transient { retry_after: None }` |
| 429 | `Transient`, `retry_after` from the `Retry-After-*` header |
| 408, 5xx, timeout, connection failure | `Transient` |
| 404, 410 | `NotFound` |
| 422 (not supported for the class) | `Unsupported` |
| 400 "Snapshot … is inactive" | the adapter activates the snapshot and retries once, then `Fatal` |
| 400 "Total CPU limit exceeded" (likewise memory, disk, GPU): the organisation's resource pool is exhausted | `Capacity` |
| 400 "… exceeds maximum allowed per sandbox" (a per-sandbox limit) | `Fatal` |
| 403 (for example a region not available to the organisation) | `Fatal` |
| any other 400 | `Fatal`. For a lifecycle call (start, pause, stop) the adapter first reads the sandbox once more, since Daytona answers 400 to a call that has become unnecessary; only if the state has not moved toward the goal is it `Fatal`. |

## The provider check

`nanode-provider-check` runs the following against any configured provider
and prints `PASS`, `FAIL`, `SKIP` or `PART` per step. `PART` means the parts
that could be checked passed and names the parts that could not; the last
line counts them, so a pass is never read as more than it is. It is the phase 0 exit check for Daytona
and the smoke test for any future adapter. It is given a control-plane URL
that it serves itself for the duration of the check. A provider that only
simulates a vendor on the checking computer (the fake Daytona) is run with
`--simulated`, which reports user switching and the own-kernel point of
step 4 as not checked. Step 1's isolation check and step 10's "stops
answering" are only as strong as what the adapter can verify and revoke:
without an isolation probe, or on a provider whose `revoke_port` does
nothing, the step is `PART`. In step 5 the check mints the boot token
itself and fails the step unless the daemon's first connection presents
exactly that token and a reconnect presents the session token of the last
`welcome`.

**The toolbox URL is pinned.** Daytona returns the toolbox's address with
each sandbox, and the adapter sends the account's API key there. It does so
only when the address has the scheme of the configured API URL and a host
that is the API's host or ends with `DAYTONA_TOOLBOX_HOST_SUFFIX` (default:
the last two labels of the API's host). Anything else is `Fatal` and
nothing is sent.

1. `capabilities()`; with `Vm` or `Container` isolation, the configured
   image yields it (on Daytona, the adapter's start-up check of the
   snapshots' class).
2. Two concurrent `create` calls with one key make one machine; `get`
   reports `Running`.
3. The vendor's auto-stop, auto-pause and auto-delete timers read back as
   off, and one that cannot be turned off (a Daytona container's
   auto-archive) as its longest (through a per-vendor hook in the adapter).
4. `exec` a program as the default user and as the agent's user and read
   its output; the kernel is the machine's own when isolation claims `Vm`.
5. `start_daemon`; the daemon, dialling out from inside the machine, reaches
   the check's control-plane URL and sends `hello`. This is where a vendor's
   egress limits show. A second `start_daemon` leaves one daemon running.
6. Write a file and start a background process.
7. `pause`; `get` reports `Paused` (after a `Disk` pause, `Stopped` or
   `Paused`); time it. `exec` fails and `get` still reports the same.
8. `resume`; time it; it reports `Memory` when `capabilities().pause` is
   `Memory`; the file is there; the background process is still running;
   the daemon reconnects.
9. Stop the machine through the vendor's own API (a per-vendor hook), then
   `resume`: it reports `Restarted`, and a daemon with a new `boot_id` sends
   `hello`.
10. Start a desktop with `exec`, `expose_port` its web port; the URL
    answers. `revoke_port`; the URL stops answering.
11. `list` by label finds the machine.
12. `destroy`; `get` reports `NotFound`; `list` no longer finds it;
    `resume` reports `NotFound`.
13. Print the times measured: create to `hello`, pause, and resume to
    `hello`.
