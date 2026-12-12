# 0031 Each user brings their own model access: a plan and an API key per provider

Date: 2026-12-11. Status: provisional. Researched the same day from the
providers' own pages, quoted below.

Until now every model call was paid for with one key the operator set
(`ANTHROPIC_API_KEY`), and only Anthropic's models could run. The owner
asked for what Nanode was always meant to be: an open-source platform
where each person brings their own model access, and for now their own
OpenAI and Anthropic subscriptions.

## What the providers allow (2026-12-11)

**Anthropic allows a Claude plan (Pro, Max, Ultra, Team, Enterprise)
only in its own, unmodified Claude Code.** Claude Code's legal page:
"Anthropic does not permit third-party developers to offer Claude.ai
login into their own applications, or to route requests through Free,
Pro, Max, or Ultra plan credentials on behalf of their users", and
developers "may not collect, store, or intermediate Claude.ai
credentials or session tokens"
(code.claude.com/docs/en/legal-and-compliance). The Usage Policy forbids
"services that route requests through consumer subscriptions or
misrepresent the product or client being used". Pi's own "Claude
Pro/Max" login works by presenting itself as Claude Code (Claude Code's
client id, `user-agent: claude-cli/…`, a system prompt that begins "You
are Claude Code"); that is the misrepresentation the policy names. What
Anthropic allows a third party: the user's own API key, or, in beta
since 2026-11-17, "linked billing" through Claude Platform OAuth, which
links a Console organization (API-billed) and not a plan. The one place
a plan may be used on someone else's machine is the unmodified Claude
Code program, signed in by the user through Anthropic's own flow
(decision 0032).

**OpenAI allows a ChatGPT plan through "Sign in with ChatGPT", for
open-source and self-hosted apps.** Its docs cover "open-source and
locally hosted apps. If you're interested in offering it in a paid or
remotely hosted app, complete the interest form"
(developers.openai.com/siwc). They describe the self-hosted case Nanode
is: sign in on a device the user holds, carry the credentials to "a
remote virtual machine" the user runs, and let that machine own the
refreshes. The terms (openai.com/policies/sign-in-with-chatgpt-terms,
effective 2026-11-04) require that requests come from "a remote runtime
only that user controls", forbid "using one user's subscription to
fulfill another user's requests", and forbid charging for plan use.
Pi itself is one of the open-source integrations OpenAI lists. The
Codex command-line client's own sign-in (its client id, the
`chatgpt.com/backend-api` endpoint) is Codex's, and using it from Nanode
would be impersonating Codex.

## What was decided

1. **A model account is a user's own access to one provider**
   (`anthropic` or `openai`), one per user, provider and kind. Each
   provider has a plan slot and a key slot. The plan is `chatgpt` for
   OpenAI (a ChatGPT plan through Sign in with ChatGPT) or `claude_plan`
   for Anthropic (a Claude plan, which runs only in Claude Code, decision
   0032). The key is `api_key`. A user may fill both; connecting another
   of the same kind replaces it.
2. **Nothing runs on the operator's account.** The operator holds no
   model key (decision 0033). A user runs a provider's models only on
   their own plan or key, the plan first.
3. **Credentials live where the user's secrets live**: sealed with the
   same key ring, under associated data that names the user, the
   provider and the kind, in a table of their own; never returned by any
   route, never logged, never in a sandbox. The one exception is a Claude
   plan's token, which goes to the `claude` process alone (decision
   0032). The model proxy adds the others to each call. The service does
   not start without an encryption key.
4. **A key is checked when it is given.** The control plane calls the
   provider's model list with it once; a key the provider refuses is not
   stored.
5. **ChatGPT sign-in is completed on the phone and finished on the
   server**, which is OpenAI's self-hosted pattern with the steps split
   so no token ever rests on the phone. The control plane makes the
   PKCE verifier, `state` and `nonce`, and keeps the host id for the
   user; the app listens on `127.0.0.1` while the system's sign-in sheet
   is open (OpenAI's flow takes only a loopback redirect, and has no
   device-code flow), hands the `code` it receives to the control plane,
   and the control plane exchanges it, checks the grant includes
   `chatgpt.tokens.use.direct`, and stores the tokens. It refreshes them
   itself, one refresh at a time per user, as OpenAI requires.
6. **ChatGPT sign-in is off unless the deployer turns it on**
   (`NANODE_CHATGPT_SIGN_IN=on`). Turning it on is right for a server one
   person runs for themselves, which is what OpenAI's open-source terms
   cover. A server that many people sign in to needs OpenAI's approval
   first (the interest form); the deployment docs say so.
7. **The model list says which provider runs each model and whether the
   user can run it now.** A thread can be created on, or switched to,
   only a model the user can run (400 `model_account_missing`
   otherwise). A thread whose account is disconnected later stops at
   its next model call with the same code. A change of model keeps the
   thread's harness (decision 0032, rule 1).
8. **OpenAI models run through Pi's own OpenAI Responses support**: a
   provider in Pi's `models.json` pointing at the daemon's forwarder, a
   proxy route of its own, metered from the stream's
   `response.completed` usage.
9. **The ledger says who paid.** Each model call through the proxy
   records whether it ran on the user's key (`user_key`) or their plan
   (`plan`). Calls on a user's key are priced at the provider's list
   price and count toward the user's budgets, which become a cap on
   their own spend. Calls on a plan cost nothing in Nanode's figures (the
   plan's limits are the provider's to enforce, and the app links to its
   usage page).

## Considered and not done

- **Pi's "Claude Pro/Max" login, or a pasted `claude setup-token` given
  to Pi.** Both put a Claude plan's token in a third-party harness,
  which Anthropic forbids; the first also impersonates Claude Code.
- **Anthropic's linked billing.** It is for Console organizations, not
  plans, needs an OAuth app Anthropic reviews, and client authentication
  through workload identity federation. An API key gives a Console user
  the same thing today.
- **Codex's own sign-in or its device-code flow.** It would let the
  sign-in happen without the loopback listener, but it is Codex's
  client, not Nanode's.
- **Exchanging the ChatGPT code on the phone and uploading the tokens.**
  It works too, but puts refresh tokens in the phone's memory and makes
  the phone, not the server, the place they were first checked.
- **Several plans or keys per provider, picked per thread.** Nothing asks
  for it yet; one of each keeps "which credential paid for this call" a
  fact of the user, not of the thread.
