# Spec: fakes of the Anthropic API, Supabase Auth and GitHub

Phase 1. One implementer. Crate `crates/nanode-fakes` (the fake Daytona and
the shared "serve on port 0" helper are already there). Read
`p1-overview.md` first, then the end of `docs/research/platform.md` ("What
a local fake must emulate") and the sections it points back to, decision
0006, and `docs/research/pi.md` for what Pi sends and expects from the
Messages API (`docs/research/pi-samples/fake-anthropic.mjs` is a working
minimal responder).

A fake is useful only as far as it is strict: it speaks the vendor's wire
format, checks what the vendor checks (keys, signatures, required headers),
and fails the way the vendor fails. Each is a library type started on port
0 with a handle for inspection, and each is also reachable from one small
binary, `nanode-fakes`, that serves all of them on given ports for manual
runs and prints the environment variables that point a control plane at
them. No key or token literal in the repository: keys are generated at run
time or passed in.

## What

1. **Fake Anthropic** (`anthropic`): `POST /v1/messages`, streaming (SSE
   with the real event sequence: `message_start`, `content_block_start`,
   deltas, `content_block_stop`, `message_delta` with cumulative usage and
   `stop_reason`, `message_stop`, with `ping`s) and non-streaming.
   - Requires `x-api-key` equal to its configured key (401
     `authentication_error` otherwise) and `anthropic-version`; rejects what
     the real API rejects for the configured models per decision 0010
     (`thinking: {type: "disabled"}` and `budget_tokens` on models flagged
     so: 400 `invalid_request_error`), so the proxy's compatibility step is
     really exercised.
   - Records every request (headers and parsed body) for assertions.
   - **Scripts.** What the model "says" comes from a script carried in the
     conversation itself, so a test drives the agent with nothing but a
     prompt. The newest user text containing
     `[[nanode-fake-script` … `]]` holds numbered steps, one per model
     call; the fake answers call k (k = number of assistant messages after
     that user message, plus one) with step k, and with a plain closing
     text when the steps run out. Step directives, several per step
     allowed, each becoming one content block in order: `say: <text>`,
     `think: <text>` (a thinking block with a dummy signature),
     `bash: <command>` and `tool: <name> <json>` (tool-use blocks with
     generated ids; `stop_reason` `tool_use`), `echo-result` (say the text
     of the last tool result), `recall: <needle>` (say whether `<needle>`
     occurs in the conversation so far, to prove restored context),
     `slow: <ms>` (delay between chunks), `chunk: <n>` (characters per text
     delta), `error: <status>` (answer that call with the provider's error
     body for that status, with `retry-after` on 429 and 529;
     `error-once:` only the first time), `hang` (send headers and
     `message_start`, then nothing). A prompt with no script gets a short
     fixed answer. Document the script language in the module's doc
     comment with an example; later phases' tests are written in it.
   - Usage is deterministic and derived from the request and response
     sizes by a stated formula, so tests can predict the metered cost;
     cache fields are reported when the request carries `cache_control`.
2. **Fake Supabase Auth** (`supabase_auth`): an ES256 signing key made at
   start; `GET /auth/v1/.well-known/jwks.json`; `POST
   /auth/v1/token?grant_type=password` and `grant_type=refresh_token`
   (requiring the `apikey` header, returning Supabase's session shape and
   its error shapes); helpers to create a user and to mint a token directly
   with chosen claims and expiry (including expired, wrong audience, wrong
   issuer, unknown `kid`, and an HS256 token for the legacy path); key
   rotation (a new `kid`, old tokens still listed or not, as the test
   asks).
3. **Fake GitHub** (`github`):
   - REST, with GitHub's shapes, status codes and error bodies: App
     authentication (verifies the RS256 App JWT against the App's public
     key, its `iss`, and `exp` at most 10 minutes ahead),
     `GET /repos/{owner}/{repo}/installation`,
     `POST /app/installations/{id}/access_tokens` (honours `repositories`
     and `permissions`; returns a long opaque token and `expires_at`),
     `GET /installation/repositories`, `GET /repos/{owner}/{repo}`,
     `POST /repos/{owner}/{repo}/pulls` (422 with GitHub's message when one
     exists for the head, or when head and base are equal),
     `GET /repos/{owner}/{repo}/pulls` with `head` and `state` filters.
     Installation tokens are checked on every call: scope to the named
     repositories, permission for the operation, expiry.
   - Git smart HTTP for each repository at
     `{git_url}/{owner}/{repo}.git/…`, served by the real
     `git http-backend` over bare repositories in a temporary directory,
     behind Basic authentication that accepts `x-access-token:<installation
     token>` with `contents` permission for that repository (read for
     upload-pack, write for receive-pack) and answers 401 with a challenge
     otherwise. Protocol v2 and gzip request bodies must work, because real
     git uses them.
   - Test helpers: create an App (returning its id and private key PEM for
     the control plane's configuration), an installation for an account, a
     repository with seed files and a default branch; read a branch's head
     and a file at a ref; list pull requests; record every request with
     the credential kind it used.
   - Webhook delivery (signed `X-Hub-Signature-256`) is phase 6: leave the
     seat.

## How we will know it works

- Fake Anthropic: the real Pi from `harness/node_modules` completes a
  scripted two-step conversation (a `bash` tool call, then a closing text)
  against it directly (the research sample driver shows how to launch Pi);
  each directive has a test; a wrong key is 401; the thinking rejections;
  usage follows the formula; requests are recorded.
- Fake Supabase Auth: a token from the password grant verifies against the
  JWKS with an independent JWT library call in the test; each bad-token
  helper produces what it says; wrong password and missing `apikey` fail
  as Supabase does.
- Fake GitHub: with the real `git` binary, clone, commit, push a branch
  and fetch it back using an installation token; a token for another
  repository, an expired token and a read-only token are refused where
  they should be; the pull-request rules; the App JWT checks.
- `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`
  and `cargo test -p nanode-fakes` pass.

## Must not

- Touch `crates/nanode-control`, `crates/nanode-daemon`, `extensions/`, or
  the fake Daytona beyond the shared helper.
- Be lenient where the vendor is strict. If you are unsure how the vendor
  behaves, look it up in its current documentation; if it cannot be
  established, encode the stricter guess and list it in your report.
