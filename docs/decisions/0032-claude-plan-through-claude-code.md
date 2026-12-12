# 0032 Anthropic's models run in Claude Code: on the user's Claude plan, then their own key

Date: 2026-12-11. Status: provisional. The owner asked for "a clean way
for our harness to use the Claude binary if a user chooses to connect
their account, and once that usage is out, back to API credit".
Researched the same day from Anthropic's own pages, quoted below.

## What Anthropic allows (2026-12-11)

Claude Code's legal page (code.claude.com/docs/en/legal-and-compliance)
gained, in August 2026, a section "Can customers offer Claude Code in
their products?":

> preinstalling or running Claude Code in your products or services
> (e.g. in hosted sandboxes or other agent infrastructure) requires
> agreeing to our Commercial Terms of Service and complying with the
> conditions below:
> - **The Claude Code binary must not be modified.** … customers may not
>   remove, disable, or restrict any authentication method built into it
> - **Customers may not pay for, resell, or intermediate Claude usage on
>   their end users' behalf.** Each end user must authenticate with their
>   own Anthropic API key, Claude subscription plan credentials, or 3P
>   inference provider credential.

and, under the rule that third parties may not "offer Claude.ai login
into their own applications" nor "collect, store, or intermediate
Claude.ai credentials or session tokens — sign-in to a Claude account
must complete through Anthropic's own flow", that this does not "prevent
an end user from signing in to the unmodified Claude Code binary with
their own Claude subscription, including where a platform hosts Claude
Code".

Claude Code's own way to sign in where no browser is at hand is `claude
setup-token`: the user runs it, signs in through Anthropic's page, and
gets a one-year token to "set … as the `CLAUDE_CODE_OAUTH_TOKEN`
environment variable wherever you want to authenticate"
(code.claude.com/docs/en/authentication). GitHub Actions is the
documented example: the token is kept as the user's repository secret
and given to the runner, and "runs use your Claude subscription instead
of API billing" (code.claude.com/docs/en/github-actions).

So: a plan may be used here only by the unmodified `claude` binary,
signed in by the user through Anthropic's own flow, with the plan's
calls going from the user's machine to Anthropic. Pi cannot do it (0031).
And whatever takes over when the plan runs out must be the user's own
credential, never the operator's key.

## Decision

1. **The harness follows the provider.** A thread's harness is chosen
   from its model's provider when the thread is created, and kept for its
   life: Claude Code for Anthropic's models, Pi for every other
   provider's. Who pays does not choose it: connecting or removing a plan
   changes only the credential under a thread. Threads made before this
   decision keep Pi. A change of model keeps the harness, since the two
   transcripts do not convert: a Claude Code thread changes only to
   another of Anthropic's models, a Pi thread only to a model that is not
   Anthropic's.

2. **Connecting a plan is the GitHub Actions pattern.** On the Models
   page, Anthropic's card offers "Use your Claude plan". It tells the
   user to run `claude setup-token` on their own computer and paste
   what it prints. That is Anthropic's flow; Nanode shows no Claude
   sign-in page of its own and never calls Anthropic with the token. The
   token is kept sealed as a model account of kind `claude_plan` (0031)
   and goes only to the `claude` process in that user's own machines.
   Not through its environment: the agent's own commands run as the same
   user and could read `/proc/<pid>/environ`. The daemon writes it on a
   pipe that `claude` reads through
   `CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR` (harness-claude-code.md).
   That variable is in Claude Code 2.1.346 but not in its documentation;
   if a later version drops it, the documented `CLAUDE_CODE_OAUTH_TOKEN`
   is the fallback, which Claude Code keeps out of its commands'
   environment. The token is not in terminals, in Pi, in the secrets
   list, in a capsule or in a log. The control plane checks only its
   shape (`sk-ant-oat`, no whitespace, at most 512 bytes); the first
   run in a machine is the real check, and a token Anthropic refuses
   marks the plan `needs_sign_in`; the turn goes on on the user's key.

3. **The binary is the published one, unmodified,** pinned to a version
   in the sandbox image with updates off. Nanode removes and restricts
   no sign-in method: it sets which credential a run uses through the
   environment, as Claude Code's documentation describes. There is no
   setting to turn it off: an operator who will not run it offers no
   Anthropic models (`docs/deploy.md`).

4. **Plan first, then the user's own API key, then the plan again.**
   With no plan connected, `claude` runs on the key from the start.
   - On the plan, `claude` talks to Anthropic directly. The model proxy
     is not in the path: Nanode does not intermediate plan calls. The
     sandbox's firewall lets the `claude` process reach
     `api.anthropic.com` and `platform.claude.com` (token refresh) while
     the plan is in use.
   - When Claude Code reports the plan used up (a `rate_limit_event`
     with `status: "rejected"`, or a turn that ends on the plan's limit),
     the daemon tells the control plane (`claude_plan.report`,
     `limited`, with `resets_at`) and, if the user has an Anthropic API key of their
     own, restarts `claude` on it: the same session (`--resume`,
     `--allow-account-switch`), with `ANTHROPIC_BASE_URL` at the
     daemon's forwarder and a dummy credential, so the real key stays in
     the control plane and the model proxy meters each call as `paid_by:
     user_key`. The turn goes on from where the plan stopped.
   - With no key of the user's own, the turn ends with `usage_limit`,
     naming when the plan resets. The operator never pays: the terms
     forbid it, and it holds no key (0033).
   - At each new turn after `resets_at`, the daemon goes back to the
     plan.
   - If the user has turned on Anthropic's usage credits for their plan,
     Claude Code bills those itself before reporting the plan used up;
     that is between the user and Anthropic.

5. **Nanode's own tools reach Claude Code as an MCP server.** A small
   stdio server, started by `claude` from the config the daemon writes,
   forwards to the daemon's socket exactly as Pi's extension does:
   `open_pull_request`, `request_approval`, `record_setup_step`,
   `browser_*`, `screen_*`, `record_screen`, `task_*`, `start_thread`.
   Claude Code keeps its own Bash, file tools and subagents; Nanode's
   `bash` override and `run_subagent` are Pi's only. Approvals come
   through Claude Code's permission requests on its control protocol
   (`can_use_tool`), which the daemon answers by the same rules as Pi's
   `tool_call` hook (a push to the default branch asks the user).

6. **The client sees the harness and the plan.** A thread says its
   harness (`pi` or `claude_code`). The Models page shows the plan's
   state, and when a used-up plan resets.

## Considered and not done

- **Pi for Anthropic's models when the user has no plan.** The harness
  would then change with who pays, and a thread made on the key could
  not move to the plan the user connects later.
- **A setting to turn Claude Code off.** The owner decided against it;
  `ANTHROPIC_ALLOWED_MODELS=none` does the same.
- **The operator's key as the fallback.** Forbidden by the second
  condition above.
- **Signing in inside each machine** (`claude auth login` in the
  thread's terminal). Allowed and storage-free, but every thread is a
  new machine, so the user would sign in for every thread. Still
  possible for anyone who prefers it: a machine whose `claude` is
  already signed in is used as it is.
- **The Agent SDK.** It drives the same binary through the same
  protocol, but needs Node beside the daemon and adds nothing the
  daemon cannot do over stdio.
- **Moving a thread between Pi and Claude Code.** Their histories do
  not convert; a thread keeps its harness.

## What is not settled

- A hosted operator offers Anthropic's models only after accepting
  Anthropic's Commercial Terms. Whether keeping the user's setup token
  sealed on the operator's server, as GitHub keeps it, counts as
  "storing" a session token under the legal page is not answered there;
  an open issue asks the same question
  (github.com/anthropics/claude-code/issues/115817). `docs/deploy.md`
  says so.
- Anthropic says plan limits "assume ordinary, individual usage". Many
  threads at once on one plan may not be ordinary.
- Untested against the real service: the exact lines Claude Code prints
  when a plan runs out, and resuming a plan's session on an API key.
