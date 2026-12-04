# 0021 Daytona container sandboxes are allowed, by a setting

Date: 2026-12-04. Status: decided by the owner ("use containers"), for
the reason below. The details under "Rules" are provisional.

## Why

Nanode asked Daytona for `linux-vm` sandboxes only and refused to start
on anything else (decision 0012, `docs/contracts/sandbox-provider.md`).
The owner's Daytona account has no Linux VM sandboxes: its quota is for
the `container` class alone, and Daytona's VM snapshots are offered to it
in no region. Asked whether to wait for VM access or to accept
containers, the owner chose containers.

## What is given up

A `linux-vm` sandbox "runs as a virtual machine with its own Linux
kernel"; a `container` sandbox "shares the kernel of the host" (Daytona's
isolation page). With a container, a fault in the kernel, or in Daytona's
container runtime, is a way out of the sandbox that a VM does not offer.
Everything Nanode itself enforces stays as it was: the agent runs as an
unprivileged user that cannot gain capabilities, the daemon's firewall
rules, and the rule that model keys never enter a sandbox.

The service says which it has: the adapter reports `Isolation::Container`
and the start-up log names the class.

## What was seen on a real container sandbox (2026-12-04)

One sandbox from Daytona's own `daytona-small` snapshot (Debian 13, kernel
6.8, user `daytona` with passwordless `sudo`), not Nanode's image:

- root inside it has every capability (`CapEff: 000001ffffffffff`);
- an `inet` table with an output chain at the `raw` priority, a
  `meta skuid` match and `reject with tcp reset` (the shape of the
  daemon's rules) loads and reads back;
- the rules bite: the `daytona` user is refused on `127.0.0.1:2280` (the
  toolbox) while root is answered, and `169.254.169.254` is refused;
- from inside, the service's Railway address, github.com, the npm
  registry and PyPI answer; example.com and wikipedia.org are reset
  (the account's tier restricts where a sandbox may connect).

Seen later the same day, on two more such sandboxes: a container accepts
`autoPauseInterval: 0` at create (it is still not sent); `pause` on a
started container answers 422 "Pausing is not supported for this
sandbox"; `stop` reaches `stopped` within seconds, a file written before
it is still there after `start`, and a process started before it is
gone. The full list is in `docs/contracts/sandbox-provider.md`.

And on a container made from Nanode's own image (snapshot
`nanode-ctr-ce322032d63c`, 2 vCPU, 4 GB, created with the adapter's
timers all in one request), by commands through the toolbox, not by the
daemon:

- the image's `nanoded`, `nft`, `node`, `chromium`, `Xvfb` and `ffmpeg`
  are there; the toolbox user is `daytona` with `sudo`, and `agent` is a
  separate user with no capabilities;
- root can mount a tmpfs at `/run/nanode` (`/run` itself is on the
  container's disk, not a tmpfs);
- the firewall rules load, the `agent` user is refused on the toolbox's
  port and root is answered;
- **Chrome's own sandbox does not start in the container** ("No usable
  sandbox": the container allows no unprivileged user namespaces). The
  daemon already starts the browser without it in that case
  (`browser.rs`, with a warning). So in a container a page that breaks
  out of Chrome's renderer has the `agent` user's rights inside the
  sandbox at once; the agent already runs anything it likes as that
  user, so the boundary is the same one, the container, but there is one
  layer fewer in front of it than on a VM where Chrome's sandbox works;
- started that way, Chrome answered in half a second, loaded a GitHub
  page, and a screenshot and a three-second H.264 recording of the
  screen were made.

The first real thread then failed at the boot file: the adapter assumed
the toolbox's file API acts as root, and in a container it acts as the
sandbox's user ("mkdir /run/nanode: permission denied"). The adapter now
stages the file as that user and has root install it (the contract's
`start_daemon` row). Driven through the adapter on a real container, the
daemon then started, switched users, set its firewall, read the boot
file and sent `hello` to the real control plane (which refused the dummy
token, as it should), and did so again after a stop and a start.

Not yet seen: a turn, and an archived container started again.

## Rules

1. **`DAYTONA_SANDBOX_CLASS`** is `linux-vm` (the default) or `container`.
   Any other value stops the service at start.
2. **Every configured snapshot must be of that class**; the start-up check
   refuses a snapshot of any other class and says which class was asked
   for. Classes are not mixed.
3. **The adapter reports what it has**: `Isolation::Vm` with a memory
   pause for `linux-vm`, `Isolation::Container` with a disk pause for
   `container`.
4. **A container is stopped, not paused.** Daytona's `pause` is for VMs
   only. For a container the adapter's `pause` stops the sandbox
   (`PauseKind::Disk`: the filesystem is kept, the processes are lost) and
   `resume` starts it and starts the daemon again. This is the path the
   control plane already takes for a provider without a memory pause.
5. **Create and lifecycle calls send only what the class accepts.** Fields
   and actions Daytona documents as VM-only (`autoPauseInterval`, the
   `pause` action) are not sent for a container. Daytona never stops or
   deletes a sandbox by itself, as now. **It can archive a container by
   itself, and that cannot be turned off**: the longest auto-archive
   interval is 30 days (a real account turned 0, and anything larger,
   into 43,200 minutes, and refused a negative value), so the adapter
   asks for that and checks it reads back. Archiving keeps the disk and
   a start restores it, which `resume` already handles; and the control
   plane destroys a warm thread's machine after 3 days by default, long
   before. (As first written this rule said "never archives"; the
   implementer found that no setting gives that.)
6. **`scripts/daytona-snapshot.sh`** makes a snapshot of either class
   from the image in the registry.
7. **The default stays `linux-vm`.** An operator who has VM sandboxes
   changes nothing.
