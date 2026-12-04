# 0015 Two users in the sandbox, and the agent is not root

Date: 2026-12-03. Status: provisional. **The second half needs the owner.**

## What was wrong

The contracts say the daemon runs as root and the agent's processes run as
an unprivileged user, so the agent cannot read the boot file or the session
token. On Daytona the adapter reaches a sandbox through the toolbox, which
runs commands as the sandbox's user, and the adapter becomes root from
there with `sudo -n`. If the agent ran as that same user, it could become
root the same way, and the split would protect nothing.

## Decision

A sandbox image has two users besides root:

- the **adapter's user** (on Daytona `daytona`, `DAYTONA_AGENT_USER`), which
  may use `sudo` without a password and which only the adapter acts as;
- the **agent user** (`agent`), which cannot. The image names it in
  `/etc/nanode/agent-user`, root-owned, and the daemon reads it there
  (`NANODE_AGENT_USER` overrides it). The daemon never takes the user from
  `SUDO_USER`.

## What this costs, and the question for the owner

The agent cannot install system packages (`apt-get install`) or change
anything outside its home and the workspace. Language-level installs
(npm, pip, cargo, and so on) work, and the image carries the common
toolchains. A repository that needs a system package the image lacks is
stuck until the image changes.

The alternative is to give the agent root in its own VM. The sandbox is
already treated as hostile and the VM is the isolation boundary, so the
loss is narrower than it sounds: a root agent could read the session
token, and with it write events into its own thread's log and its own
capsule without going through the harness. It could reach nothing of
another thread or user, and no model key or GitHub token, because none is
in the sandbox. What would be lost is the guarantee that the event log is
an honest record of what the agent did.

Until the owner chooses, the agent is not root.

## Not yet known

Whether, on a real Daytona VM, a process inside the sandbox can call the
toolbox on a local port without credentials. If it can, the agent can act
as the adapter's user and become root, whatever the image does, and the
image will need a firewall rule for it. One check against a real account
settles it; it is on the list in `NEEDS_FROM_OWNER.md`.
