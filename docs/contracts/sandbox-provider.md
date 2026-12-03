# Sandbox provider

The control plane reaches a sandbox vendor only through this interface. A
provider is a Rust type that implements the `SandboxProvider` trait in
`crates/nanode-sandbox`. Swapping vendors means writing one adapter; nothing
else in Nanode names a vendor.

The interface is deliberately small. A provider supplies a machine and a way
to pause it. Everything Nanode does inside the machine goes through the
daemon, which is the same on every provider.

## What a provider must do

| Operation | Contract |
|---|---|
| `create(spec)` | Start a machine from `spec.image` with `spec.size`, carrying `spec.labels`, and start the Nanode daemon in it with `spec.boot` in its environment. **Idempotent on `spec.key`**: called again with the same key, it returns the machine it made the first time. Returns a `SandboxRef`. |
| `get(ref)` | The machine's current `SandboxInfo`, or `None` when the provider no longer knows it. |
| `pause(ref)` | Stop paying for compute while keeping the disk. Returns `PauseKind::Memory` when processes survive, or `PauseKind::Disk` when only the filesystem does. Idempotent. |
| `resume(ref, boot)` | Bring a paused machine back. After a `Disk` pause the provider must start the daemon again with the new `boot` environment; after a `Memory` pause the running daemon reconnects by itself and `boot` is unused. Idempotent. |
| `destroy(ref)` | Delete the machine and its disk. Idempotent: destroying something already gone succeeds. |
| `list(labels)` | Every machine the provider holds that carries all the given labels, in any state. Used by the orphan sweep. |
| `exec(ref, command)` | Run one command and return its exit code and output. Used to bootstrap and diagnose, never for agent work. |
| `live_view(ref, port)` | A `LiveView`: a URL at which the given port inside the machine can be reached by the phone, its kind (`NoVncPage` for an HTTPS page, `VncWebSocket` for a raw RFB-over-WebSocket endpoint), and its expiry. The URL must be scoped to that port and must expire; an adapter never hands out a credential that reaches anything else in the machine. |
| `capabilities()` | What this provider can do (below). |

## Types

```rust
pub struct SandboxSpec {
    pub key: String,                 // idempotency key: "{thread_id}-{generation}"
    pub image: String,               // opaque template handle; the adapter's configuration maps it to a snapshot or image
    pub size: SandboxSize,           // vcpus, memory_mib, disk_gib
    pub labels: BTreeMap<String, String>,   // always includes nanode=1, nanode-thread, nanode-env
    pub boot: BootEnv,
}

pub struct BootEnv {
    pub control_url: Url,            // where the daemon dials
    pub boot_token: String,          // single-use, short-lived
    pub thread_id: Uuid,
}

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

pub enum SandboxState { Starting, Running, Pausing, Paused, Destroying, Destroyed, Error, Unknown }

pub enum PauseKind { Memory, Disk }

pub struct Capabilities {
    pub pause: Option<PauseKind>,    // None: cannot pause at all; warm is skipped and threads go active → cold
    pub isolation: Isolation,        // Vm (own kernel), Container (shared kernel), Process (local development only)
    pub live_view: bool,
    pub blocks_metadata: bool,
    pub max_concurrent: Option<u32>,
    pub rates: Rates,                // per-second prices for metering
}
```

`BootEnv` reaches the daemon as the environment variables
`NANODE_CONTROL_URL`, `NANODE_BOOT_TOKEN` and `NANODE_THREAD_ID`. These are
the only values a provider is given to pass in, and the boot token is useless
after first use.

## Rules for adapters

- **No hidden state.** An adapter holds configuration and an HTTP client.
  Everything it needs to act on a machine is in `SandboxRef` or can be found
  from the labels. The control plane can restart at any time.
- **Errors say whether to retry.** Every error is `Transient` (timeouts, 5xx,
  conflicts while the machine is busy, rate limits with an optional
  retry-after; the caller retries with backoff), `NotFound`, `Capacity`
  (quota or concurrency limit; the caller queues the thread), `Unsupported`
  (the provider cannot do this at all), or `Fatal`.
- **Operations finish before they return.** Vendors differ: some answer at
  once and expect polling, some return an operation handle. The adapter
  hides that and returns when the machine has reached the requested state
  or the deadline has passed.
- **Nanode owns the clocks.** The adapter turns off the vendor's own
  auto-stop, auto-pause and auto-delete timers at create. Idle and age are
  decided by the control plane alone.
- **Warm can be lost.** A vendor may drop a paused machine. `resume` on a
  machine that is gone returns `NotFound`, and the control plane falls back
  to a cold restore. A thread is never warm without a committed capsule.
- **Timeouts.** Every call has a deadline. `create` and `resume` return when
  the machine is running, not when the daemon has connected; the control
  plane waits for the daemon separately.
- **Isolation is explicit.** An adapter that can produce more than one
  isolation class creates the strongest one and reports it in
  `capabilities()`. The control plane refuses to start with a provider whose
  isolation is `Process` unless `NANODE_ALLOW_INSECURE_LOCAL_PROVIDER=1`.
- **Network policy.** Where the provider allows it, the adapter blocks cloud
  metadata addresses (`169.254.0.0/16`, `fd00:ec2::/32`) at create. Where it
  does not, `capabilities().blocks_metadata` is false and the daemon applies
  a firewall rule at boot as a second-best measure.
- **The image decides the isolation class** on vendors where that is how it
  works. The adapter checks at startup that the configured template yields
  the isolation it reports, and refuses to start otherwise.
- **Labels.** Every machine is labelled so `list` can find it and a human can
  tell what it is in the vendor's console.

## Providers

| Name | Isolation | Pause | Used for |
|---|---|---|---|
| `daytona` | VM | See `docs/research/daytona.md` | Production default |
| `local` | Process | Memory (`SIGSTOP`) | Development and tests. Runs the daemon as a child process in a temporary directory. No isolation whatsoever. |

## The provider check

`nanode-provider-check` runs the following against any configured provider
and prints a pass or fail per step. It is the phase 0 exit check for Daytona
and the smoke test for any future adapter.

1. `create` a machine; `get` reports `Running`.
2. `exec` a command and read its output; confirm the kernel is the
   machine's own when isolation claims `Vm`.
3. Write a file and start a background process.
4. `pause`; `get` reports `Paused`; time it.
5. `resume`; time it; the file is there; for a `Memory` pause the background
   process is still running.
6. Start a virtual display and a VNC server with `exec`, fetch `live_view`
   for its port; the URL answers.
7. `list` by label finds the machine.
8. `destroy`; `get` reports `Destroyed` or `None`; `list` no longer finds it.
9. `create` twice with one key returns one machine.
