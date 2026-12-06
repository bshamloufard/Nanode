# Spec: model proxy, git proxy, GitHub client

Phase 1. One implementer. Modules `model_proxy`, `git_proxy`, `github` and
`pricing` of `crates/nanode-control`. Read `p1-overview.md` first, then
`docs/contracts/daemon-protocol.md` (Connections, Tokens, Forwarder, Git,
Codes), `docs/contracts/data-model.md` (Usage), decisions 0004, 0007 and
0010, and in `docs/research/platform.md` the sections on the Anthropic API
and the GitHub App. This is security-boundary code: these two proxies are
what stand between a hostile sandbox and the model key and GitHub.

Already in the crate, written by the orchestrator: `tokens.rs`, `seams.rs`
(`ProxyBackend`, `GitHubApi`), `config.rs`, and placeholder files for your
modules holding the public signatures the rest of the control plane calls.
Keep those signatures. Everything that touches the database goes through
`ProxyBackend`, which another implementer is implementing now; you test
with an in-memory implementation of it.

## What

1. **Model proxy**: `POST /v1/proxy/anthropic/v1/messages`.
   - Authenticate: `Authorization: Bearer <proxy token>` (or `x-api-key`
     carrying it), verified with `TokenSigner`, then
     `ProxyBackend::authorize`. Failures are 401 `proxy_unauthorized` and
     403 `thread_not_running`. Every error the proxy itself makes has
     the body daemon-protocol.md gives under Codes: Anthropic's envelope
     with Nanode's code in it,
     `{"type":"error","error":{"type":"<anthropic type>","message":"…","code":"<nanode code>"}}`,
     so the harness reports it sensibly (`authentication_error` for 401,
     `permission_error` for 403, `invalid_request_error` for 400 and 413,
     `billing_error` for 402, `api_error` otherwise). Add this body to
     `nanode-proto` as a type with a fixture; it is not there yet.
   - Check the budget (`ProxyBackend`; 402 `budget_exceeded`).
   - Parse the body as JSON only as far as needed: `model` must be in
     `ANTHROPIC_ALLOWED_MODELS` and is the thread's model (else 400); set the thread's effort, if it has one, as `output_config.effort`;
     `stream` may be true or false; apply the thinking compatibility step
     of decision 0010 for models flagged for it in the price table.
     Bodies over 32 MiB are refused.
   - Forward to `{ANTHROPIC_BASE_URL}/v1/messages` with the real key in
     `x-api-key`, the client's `anthropic-version` (default from
     configuration) and those `anthropic-beta` values that are on
     `ANTHROPIC_ALLOWED_BETAS` (others dropped), and no other
     client header: strip `authorization`, cookies, `x-nanode-*`,
     `x-forwarded-*`. Never follow a redirect. The query string is not
     forwarded.
   - Stream the response back as it arrives (no buffering of the whole
     body), passing status and the provider's error bodies through
     unchanged, including 429 and 529 and their `retry-after` headers. Strip
     response headers that name the account (`anthropic-organization-id`,
     request ids are fine).
   - Meter: read usage from the stream as it passes (`message_start` and
     the cumulative `message_delta`) or from the JSON body when not
     streaming, and when the call ends, however it ends, including a client
     that hangs up, record one ledger row through `ProxyBackend` with the
     tokens seen so far, the cost from the price table, and the `turn_id`
     from `x-nanode-turn`. Mark the call in flight from start to record
     (`ProxyBackend` in-flight tracking) so `turn.completed` can wait.
   - Deadlines: connect 10 s; no total deadline on a stream, but an idle
     read timeout of 10 minutes. This route must not be cut by a
     request-timeout layer.
2. **Pricing** (`pricing`): a table from model id to prices per million
   tokens (input, output, cache read, cache write at 5 minutes and 1 hour)
   and flags (`rejects_disabled_thinking`), with built-in defaults for the
   models the claude-api documentation lists today (check the current
   prices; do not write them from memory), overridable by a JSON file
   (`PRICING_TABLE_PATH`). Cost is integer micro-dollars, rounded up.
3. **GitHub client** (`github`), implementing `GitHubApi`: an App JWT
   (RS256, 9 minutes, `iss` the client id or app id), the installation of a
   repository (`GET /repos/{owner}/{repo}/installation`), an installation
   token scoped to that one repository with the permissions needed
   (`contents: write`, `pull_requests: write`), cached until 5 minutes
   before it expires, the repository's default branch (cached 5 minutes),
   and `open_pull_request`. A pull request that already exists for the
   same head and base returns the existing one. `X-GitHub-Api-Version`
   from configuration. Tokens are about 520 characters; nothing assumes a
   length. GitHub's failures map to `github_error` with the status kept
   for logs, never the token.
4. **Git proxy**: the four routes of daemon-protocol.md, Git, exactly:
   Basic authentication with the git token; the thread-state and
   repository checks; for `git-receive-pack`, parse the pkt-line commands
   at the head of the body without buffering the pack (handle `gzip`
   request bodies, which git sends for large negotiations, and protocol
   v2 on upload-pack, which you pass through); the approval check for
   default-branch updates (deletes and creates of the default branch
   count); the `report-status` rejection that git prints as a rejected
   push, with side-band framing when the client asked for it; streaming
   pass-through to `{GITHUB_GIT_URL}/{owner}/{repo}.git/…` with the
   installation token as Basic `x-access-token`; headers limited to what
   git needs (`content-type`, `accept`, `content-encoding`,
   `git-protocol`). Owner and repository names are validated against
   GitHub's character set before anything is built from them; no other
   path under the upstream can be reached.

## How we will know it works

Tests with an in-memory `ProxyBackend`, in-test upstream servers (a canned
Anthropic SSE server; for git, a real `git http-backend` behind a tiny CGI
bridge or the fake GitHub if it has landed) and the real `git` binary as
the client:

- model proxy: the upstream sees the real key and never the proxy token;
  a wrong, expired, wrong-kind or old-generation token is refused; a
  thread not running is 403; streaming arrives incrementally (first bytes
  before the upstream finishes); usage is recorded once, with the right
  numbers, for a complete stream, a non-streamed answer, an upstream
  error, and a client that hangs up midway; 429 and 529 pass through with
  `retry-after`; the thinking step rewrites exactly what decision 0010
  says and nothing else; a disallowed model is refused; hop-by-hop and
  identifying headers do not leak either way.
- git proxy: clone, fetch and push of a feature branch succeed through the
  proxy with real git; a push to the default branch is rejected and git
  shows `approval_required`; with a matching approval it succeeds; with an
  approval for a different commit it is rejected; a multi-ref push with
  one default-branch update is rejected whole; another repository is 404;
  missing credentials get the 401 challenge; the installation token never
  appears in what the client receives.
- GitHub client against an in-test server: the JWT verifies with the
  public key, tokens are cached and refreshed, repository scoping is
  requested, pull-request creation is idempotent.
- pricing: cost arithmetic, rounding, unknown model.

`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`
and `cargo test -p nanode-control` pass.

## Must not

- Touch any other module of `nanode-control`, or `crates/nanode-daemon`,
  `crates/nanode-fakes`, `extensions/`. In `crates/nanode-proto`, only the
  error-body type named above and its fixture.
- Log a key, a token, a request or response body, or a full upstream URL
  with credentials.
