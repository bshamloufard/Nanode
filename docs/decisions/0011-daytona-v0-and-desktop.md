# 0011 Daytona v0, and who runs the desktop

Date: 2026-12-03. Status: provisional.

**Target Daytona v0** (`https://app.daytona.io/api`). Daytona v2 launched as
an alpha two days ago with a different API, and Daytona's own upgrade guide
tells workloads that pause and resume to stay on v0. The provider interface
holds no v0 shapes, so a v2 adapter is one new file.

Findings that shaped the interface (details in `docs/research/daytona.md`):

- The VM class is a property of the **snapshot**, not of the create call.
  The adapter checks at startup that the configured snapshot is `linux-vm`.
- Pause with memory exists for the VM class only. Resume is the `start`
  call. Processes survive a pause, so the daemon reconnects by itself.

  (Later: [decision 0021](0021-daytona-container-sandboxes.md) allows
  `container` sandboxes by a setting, `DAYTONA_SANDBOX_CLASS`. The check
  above is then for that class, and a container, which cannot pause, is
  stopped and its daemon started again on resume. `linux-vm` stays the
  default.)
- Nothing starts the daemon for us. The adapter starts it through Daytona's
  process API after create and after a stop and start, never after a
  resume.
- Daytona's own idle timers are turned off; Nanode decides when to pause.
- On tiers 1 and 2 a sandbox can reach only an allowlist of hosts. It
  includes `*.railway.app`, so the control plane's default Railway domain
  works; a custom domain needs tier 3.
- v0 cannot block the cloud metadata address without blocking everything.
  The daemon adds a firewall rule at boot, which is weaker than a provider
  rule. Noted in the security pass.

**The daemon runs the desktop.** The plan says to use the provider's
built-in VNC stream. Daytona's built-in desktop is a set of processes it
starts inside the sandbox; other vendors differ. To keep one code path that
can be tested without any vendor, the daemon starts the X display, window
manager and VNC server itself, and the provider's only job is to hand out a
signed, expiring URL for the VNC port. On Daytona that is a signed preview
URL for noVNC, which is still the provider's stream as far as the phone is
concerned.

**The plan's reason for encoding video ourselves is out of date** (Daytona
now records H.264 too), but Nanode still records with its own ffmpeg so the
recorder does not depend on the vendor.

The phase 0 check of Daytona has run only against a fake of its API.
