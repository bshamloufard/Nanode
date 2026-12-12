# 0033 The operator holds no model keys: a user's plan first, then the user's own key

Date: 2026-12-12. Status: provisional. Changes 0031 and 0032.

## What the owner decided

The owner, on who pays for model calls:

> Nanode will not have any keys or API's it's the job of the user who
> uses nanode to connect their plan, and to connect their api, whether
> it's gpt, claude etc … when they use up all their claude and gpt usage
> on their subscription plans that are subsidized THEN we use their own
> gpt and anthropic keys

And, asked whether that meant the users' keys are not stored either:

> we would obviously store the keys but it's their keys not ours

So: **the operator holds no model keys.** Users' own API keys, ChatGPT
sign-ins and Claude plan tokens are stored, sealed, exactly as before
(0031, 0032); what goes is the operator's own key and every way the
server paid for a user's call. And for each provider, a user's
subscription plan runs first; their own key takes over when the plan is
used up, and the plan comes back when it resets. 0032 already did this
for Claude; this does it for ChatGPT too.

## What changes

1. **No server key.** `ANTHROPIC_API_KEY` is gone from the
   configuration, from `--check-config` (which names one left set, and
   says it is ignored), from the model proxy and from `.env.example`.
   There never was an OpenAI one. A model is available to a user only
   when they have a usable plan or key for its provider. With neither,
   thread creation, a model change and the proxy answer
   `model_account_missing`, as 0031 defined for that case. The secrets
   key (`SECRETS_ENCRYPTION_KEY`) is now required: without it nothing a
   user connects can be stored, so no model could run, and the service
   does not start.

2. **Every call is paid by the user.** The ledger's `paid_by` is written
   `plan` or `user_key`. `server` stays a value the column takes, for
   rows written before this change, and is no longer written.

3. **A ChatGPT sign-in and an OpenAI key side by side.** Until now a
   user had one model account per provider, and connecting a key
   replaced a sign-in. Now an OpenAI user may hold both: model accounts
   are one per (user, provider, kind), and each is connected and removed
   on its own (`DELETE /v1/model-accounts/{provider}/api-key`, `DELETE
   /v1/model-accounts/openai/chatgpt`). The client's view of a provider
   shows its `plan` and its `key` separately (client-protocol.md, Model
   accounts).

4. **The ChatGPT plan first, then the key.** An OpenAI call runs on the
   plan while it is connected, accepted and not used up; otherwise on
   the user's OpenAI key; otherwise it is refused. When OpenAI answers a
   plan call that the plan's usage limit is reached, the model proxy:
   - marks the plan `limited` until the reset time OpenAI gives, or five
     hours from now when it gives none, and never more than eight days
     ahead (ChatGPT's longest window is a week);
   - before any byte of the answer reaches the machine, makes the same
     call again on the user's key, metered `user_key`; the turn goes on
     as if nothing happened;
   - with no key, answers 429 `usage_limit`, naming when the plan resets,
     in a form Pi does not retry (daemon-protocol.md, Model proxy).
   Later calls go straight to the key until the reset time, then to the
   plan again. A plain rate limit (a 429 that does not say the plan is
   used up) is not the plan's end and passes through, as before. Two
   calls that find the plan used up with different reset times leave
   the later one. A plan OpenAI no longer takes
   (`subscription_sharing_user_not_eligible`) is marked `needs_sign_in`
   and the call goes on on the key the same way. A plan that cannot be
   used just now (OpenAI's sign-in server does not answer a refresh, or
   the server lacks the key the plan was sealed with) does not keep a
   working key from running the call; with no key, the call is refused
   as before and the plan tried again at the next. Once the client has
   gone, no call is made again on the key: it costs the user, and no one
   would read the answer.

5. **0032's rule stands and is now everyone's:** a Claude Code thread's
   calls through the proxy run on the user's own key and nothing else.
   With no server key, every thread is held to the same rule.

## How "used up" is recognised

OpenAI's "Sign in with ChatGPT" documentation (Errors and recovery, and
Models and inference) names `subscription_sharing_usage_limit_exceeded`
as a 429 when the plan's usage is used up, sent either before the answer
or as a `response.failed` event after the stream has begun. It also says
not to infer a reset time from that code alone. Codex, OpenAI's own
client, reads `usage_limit_reached` as the error's `type`, with
`resets_at` (Unix seconds; older builds `resets_in_seconds`) and
`plan_type`, and reads the window's reset from `x-codex-primary-reset-at`
and `x-codex-secondary-reset-at` (codex-rs, `api_bridge.rs`). The proxy
takes any of these: the business-plan code
`subscription_sharing_workplace_individual_usage_limit_exceeded` too.

A plan's stream is held back until its first event after
`response.created`, `response.in_progress` and `response.queued`, so a
plan that is found used up before any output can still go on on the key
with nothing sent. Those three echo the request's instructions and tools
and do not count against the 64 KiB the hold may read past them; the
whole hold is bounded at 4 MiB. An `error` event there is read as an
error answer is: one that names the plan's end is its end. Found after
output began, it is too late to retry: the answer passes through as the
provider sent it, and the plan is marked for the next call. A read error
or idle timeout while the stream is held reaches the client as a cut
body, not as a clean end.

## Reasoning made under the other account

Pi asks OpenAI for `reasoning.encrypted_content` and sends each earlier
reasoning item back with the next call (harness-pi.md). OpenAI encrypts
it for the account that made it. A thread that moves from the ChatGPT
plan to the user's key, or back after the reset, replays items the new
account cannot open, and OpenAI refuses the whole call: 400
`invalid_encrypted_content`, "The encrypted content … could not be
verified. Reason: Encrypted content organization_id did not match the
target organization." (openai/codex issues 3942, 12934 and 53713; older
answers carry the same message with a `null` code, and a stream may
carry it as an `error` event). Codex treats it as final and says not to
switch accounts within a session; from GPT-6.2 on, OpenAI drops such
items itself and the call goes through (pi-ai, `appendReasoningRemovals`).

So the proxy, when OpenAI refuses a call's reasoning that way before any
byte of the answer has gone to the machine, sends the same call once
more on the same credential with every encrypted reasoning item taken
out of its input, and the ids of its tool calls with them (OpenAI pairs
a tool call's id with the reasoning item it came with). The call is
metered once: the refused attempt costs nothing. The model loses its
hidden reasoning from earlier turns; the transcript, the tool calls and
their results are kept. This applies to every OpenAI call, plan or key,
and to the plan-to-key retry above.

Considered and not done: removing the reasoning whenever a call's
credential differs from the thread's last one. Which account made an
item cannot be read from it, a thread's calls may interleave, and the
proxy would need to keep per-thread state to guess; OpenAI's refusal is
the one reliable signal.

## Considered and not done

- **Keeping an optional operator key** as a last fallback for users
  with nothing connected. The owner decided against it; for Claude Code
  threads Anthropic's terms forbid it anyway (0032).
- **Retrying a plan call on the key after part of the answer was sent.**
  The harness would see two answers to one request. The next call takes
  the key instead.
- **Trusting a plain 429 on a plan as its end.** OpenAI rate-limits
  plans per minute too; marking the plan for hours on one of those would
  move a user to paid calls for nothing.
- **Probing the plan again before its reset time.** OpenAI gives no way
  to ask a plan's remaining usage outside a call, and probing with a
  call costs the plan.

## What is not settled

- The exact body and headers OpenAI sends a third-party app when a plan
  runs out, with no `x-codex-*` headers on the `/v1` route (an open
  Codex issue, #54219, says none are sent there). Everything here is
  built and tested against a fake written from the documentation.
- Whether five hours is the right guess when OpenAI gives no reset
  time. A plan marked too long sends calls to the key early; too short,
  and one call a window learns it again.
- The reasoning retry is built from the error users report and tested
  against a fake; it has not met OpenAI. Pi keeps replaying the refused
  items, so every later call of such a thread pays one refused round
  trip before it is sent again, until those items leave Pi's context.
  If that turns out slow, the daemon could drop them (another agent's
  side) or the proxy could remember per thread to strip them up front.
- A self-hoster who ran on `ANTHROPIC_API_KEY` must now connect that key
  on the Models page; until they do, their threads stop at their next
  model call with `model_account_missing`.
