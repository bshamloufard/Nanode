# Security

Enforced by the code, whatever the model does:

- Only the people `NANODE_ALLOWED_USERS` lists can use the service at
  all, and each of them is rate-limited.
- A model provider's API key never enters a sandbox, and neither do the
  tokens of a ChatGPT plan: the daemon's local forwarder swaps a dummy key
  for a short-lived proxy token, and the control plane adds the real
  credential.
- **A Claude plan is different.** If you connect one, its token goes to the
  machines of your own Claude Code threads, because Claude Code itself must
  hold it ([decision 0032](decisions/0032-claude-plan-through-claude-code.md)).
  It is in the memory of the daemon and of the `claude` process, handed over
  on a pipe, and Nanode puts it in no environment variable, argument, file,
  log or saved state there. The agent's commands run as the same user as
  that process, so count the token as something a hostile agent might
  reach. If that is not acceptable to you, connect an API key and no plan.
- Sandboxes take no inbound connections; the daemon dials out. In the
  sandbox image the agent is an unprivileged user, and the daemon blocks
  the cloud metadata addresses.
- On Daytona each thread has a machine of its own. With the default class
  `linux-vm` it is a VM with its own kernel. With
  `DAYTONA_SANDBOX_CLASS=container` ([decision 0021](decisions/0021-daytona-container-sandboxes.md))
  it is a container that **shares the host's kernel** with other
  sandboxes: a fault in that kernel or in Daytona's container runtime is
  a way out of the sandbox that a VM does not offer. The service says
  which it has (`--check-config`, and the start-up log).
- No GitHub token enters a sandbox: git goes through the control plane's
  proxy, which adds a token scoped to the thread's one repository and holds
  a push to the default branch until you approve it.
- Your secrets are encrypted at rest (AES-256-GCM) and redacted from
  events (not from terminals); users are kept apart by row-level security,
  and storage is reached only through short-lived signed URLs.
- Every model call has a ledger row; what the agent does is an event in
  the thread's log, and every push GitHub accepted is recorded by the
  control plane itself (`git.pushed`), not by the agent.

Depends on the model behaving: everything else. The agent runs with every
secret of its user and open internet access, and text in a repository or a
web page can steer it; asking before it deploys or spends money is its own
choice. On Daytona, the vendor's own in-machine tools run commands as
root for whoever reaches them; the daemon's firewall refuses the agent
their ports, which has not yet been checked on a real Daytona sandbox.
The fake stack's local sandboxes have no isolation at all. Details and
known gaps:
[architecture.md](architecture.md) (sections 6, 11 and 13) and
[history/reports/phase-7/security-pass.md](history/reports/phase-7/security-pass.md).
