# Spec: linking GitHub, webhooks and CI triggers

> **Changed after review.** Linking no longer ends with a confirmation
> page and `POST /v1/github/callback/confirm`: the page shows a link code
> and the signed-in client sends it to `POST /v1/github/link` (review
> finding S3; decision 0019 rule 2; client-protocol.md, "Linking
> GitHub"). The CI rules changed too (S1, S2, S6; webhooks.md). This
> brief is kept as it was written.

Phase 6. One implementer. In `crates/nanode-control`: `github` (the client
routes and the linking flow), new modules `webhooks` and `triggers`,
`store/installations.rs`, `store/watches.rs`, one migration
(`supabase/migrations/20261207100000_github_links.sql`), and tests; in
`crates/nanode-fakes`: `github` (the App's install and authorisation
pages, the user routes, webhooks, CI). Read `p6-overview.md` first, then
decision 0019 (rules 1 to 8), `docs/contracts/webhooks.md`,
`client-protocol.md` (the three GitHub routes, Linking GitHub, Codes),
`data-model.md` (`github_links`, `github_installations`,
`github_installation_repos`, `github_link_attempts`, `thread_watches`,
`webhook_deliveries`, Inputs), `events.md` (`trigger.received`), and
`docs/reports/phase-1/review-security.md` (finding 1: why a thread may
use a repository only through a link to its user).

Phase 1 left the linking flow out: tests seed `github_installations`.
This spec builds it, and everything GitHub tells Nanode afterwards.

## Seams already written

- `nanode_proto`: the new fields of `GET /v1/github/install-url` and
  `GET /v1/github/repos`, `codes::CI_TRIGGER_LIMIT`.
- Another implementer works in the same crate on `terminals` and
  `secrets`, with its own migration (`20261207000000_…`). You will both
  add routes in `api.rs`, settings in `config.rs` and fields to the app
  state: keep your additions together, on their own lines.

## What

Check each GitHub behaviour against GitHub's current documentation
("Generating a user access token for a GitHub App", "About the setup
URL", "REST API endpoints for GitHub App installations", "REST API
endpoints for collaborators", "Validating webhook deliveries", the
`workflow_run` payload, the Actions jobs and logs routes) and encode
nothing from memory. The orchestrator confirmed these on 2026-12-03:
`state` given on `https://github.com/apps/<slug>/installations/new` comes
back on the callback with `code`, `installation_id` and `setup_action`
when "Request user authorization (OAuth) during installation" is on; the
code is exchanged at `https://github.com/login/oauth/access_token` with
the client id and client secret (errors come back as 200 with an `error`
field); `GET /user/installations` and
`GET /user/installations/{id}/repositories` take the user token and give
each repository's `permissions`; and
`GET /repos/{owner}/{repo}/collaborators/{username}/permission` works
with an installation token that has Metadata read.

1. **Linking**, as the client contract ("Linking GitHub") and the data
   model define it:
   - `GET /v1/github/install-url` makes a `state` (32 random bytes;
     stored as its SHA-256 with the user and a ten-minute expiry) and
     answers the install URL and the authorise URL
     (`https://github.com/login/oauth/authorize` with the client id, the
     `state` and the callback as `redirect_uri`).
   - `GET /v1/github/callback`: checks and uses up `state` (one
     statement, so two callbacks cannot both use it); exchanges `code`
     (new setting `GITHUB_APP_CLIENT_SECRET`; never follow a redirect
     with the secret); reads `GET /user`, every page of
     `GET /user/installations` and, for each, every page of
     `GET /user/installations/{id}/repositories`, keeping the
     repositories whose `permissions.push` is true; then forgets the
     token (it is never stored, logged or put in an error). Bounds: at
     most 100 installations and 5,000 repositories in all, 30 seconds;
     past a bound the page says to narrow the App's installation.
     `installation_id` and `setup_action` from the URL are ignored.
     It stores what was read on the attempt with a second random value
     (as its SHA-256) and answers the confirmation page: the Nanode
     account's label (the email from the user's token when
     `install-url` was called, else a short form of the user id), the
     GitHub login, the repositories by installation (at most 50 named,
     then a count), and one form that posts the second value.
   - `POST /v1/github/callback/confirm`: checks and uses up that value
     and, in one transaction, replaces the user's `github_links`,
     `github_installations` and `github_installation_repos` rows with
     what was read, and deletes the watches of repositories no longer in
     the set. Answers a page saying it is done.
   - Both pages: no script, no outside resource, every value from GitHub
     HTML-escaped, `Content-Security-Policy: default-src 'none';
     frame-ancestors 'none'; form-action 'self'; base-uri 'none'`,
     `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`,
     `Cache-Control: no-store`. Any failure answers one plain page that
     says linking did not happen and to start again, with no detail.
   - `DELETE /v1/github/link` removes the user's link rows and watches.
   - The fake GitHub lets a test drive the whole flow without a browser.
2. **The check at use.** One function answers "may this user use this
   repository now": the repository is in the user's set; the installation
   GitHub reports for it is that row's (the phase 1 check); and GitHub,
   asked with the installation's token for the linked login's permission
   on the repository, says `write` or `admin` for the GitHub user id
   that was linked (the answer names the user; a login that now belongs
   to someone else does not pass). The last answer is kept five minutes
   per user and repository. GitHub being down is `github_error`, not a
   pass. It replaces phase 1's check at thread creation, in the git
   proxy and in `pr.open`, and is asked before a CI trigger is appended.
   Keep the old check's tests passing by linking in their setup.
3. **`GET /v1/github/repos`**: the user's linked repositories by
   installation with their default branches, read from GitHub with
   installation tokens (a repository GitHub no longer lists is left
   out); kept a minute per user.
4. **Webhooks.** `POST /v1/webhooks/github` exactly as `webhooks.md`
   defines it: the order of checks, the handled events, the work done
   after the answer and taken up again by the scheduler's tick, the
   sweep of old rows. The body limit applies before the signature is
   computed. Use a maintained HMAC crate and its constant-time verify.
5. **Watches**, as `webhooks.md` ("Watches") defines them. The git proxy
   already parses a push's ref updates and `pr.open` already knows the
   branch; add the smallest hook in each and report it.
6. **CI triggers**, as `webhooks.md` ("CI runs") defines them: the text's
   exact form, the quoting of the log, the cut of names, `trigger_id`
   once per thread, the count and the fourth failure's notice, the reset
   by a passing run and by a user message (one call where a message is
   accepted; report where you put it). The trigger is appended and wakes
   the thread the way the `recovery` trigger does, and goes through the
   queue and the budgets like a message. Fetch the failed job and its
   log as GitHub's documentation describes (the logs route answers a
   redirect to a short-lived URL: follow it without the token, with a
   size cap of 1 MiB read and a time limit).
7. **The fake GitHub** grows: the install page and the authorise page
   (as redirects a test can follow), the code exchange, `GET /user`,
   `GET /user/installations`, the user's repositories of an
   installation with permissions a test sets, the collaborator
   permission route, a CI a test scripts ("the next run for this branch
   fails with this log", "passes"), the run's jobs and log routes, and
   webhook delivery signed with the secret it was started with,
   including sending the same delivery twice and sending one with a bad
   signature.

## How we will know it works

Against real Postgres and the fake GitHub:

- linking: the whole flow links the account and exactly the repositories
  the GitHub user can push to (one it can only read is left out, and so
  is one of an installation it cannot reach); nothing is linked before
  the confirm; a callback with an unknown, expired or used `state`, a
  refused code, or a confirm with an unknown, expired or used value
  links nothing; two confirms at once link once; linking as another
  GitHub user replaces the set; the pages carry the headers and escape a
  hostile repository name and login; no token, code or `state` is in the
  captured log;
- the check at use: a thread on a linked repository can be created; one
  on a repository of the same installation that the GitHub user cannot
  push to is refused; so is another installation's; after the fake
  takes the user's push permission away the git proxy and `pr.open`
  refuse within the cache's time (shorten it in the test); a login taken
  over by another GitHub user id does not pass; GitHub failing gives
  `github_error`;
- repos: lists the user's linked repositories and nobody else's;
- webhooks: a good delivery is accepted; a bad or missing signature is
  401 and changes nothing; the SHA-1 header alone is refused; the same
  delivery twice acts once (race two of them); a 1 MiB body is handled
  and a larger one is 413; with no secret configured the route is 404;
  an installation deleted on GitHub is unlinked and its threads' next
  git call is refused; repositories removed lose their rows and watches;
  work left after a restart is done by the tick;
- watches: a push and a pull request each record one; `head_sha` follows
  later pushes; a deleted branch and a closed pull request drop it; the
  twenty-first drops the oldest;
- triggers: a failing run on the watched head wakes a cold thread with
  one `trigger.received` of the contract's form; a stale commit, a
  passing run, an unwatched branch, another installation, and a user who
  can no longer push do nothing; the log is quoted, cut at 8 KiB at a
  line start, and a line of dashes in it cannot end the quote; a
  payload name with a newline is cut to a line; a log that cannot be
  fetched still gives a trigger saying so; the fourth failure in a row
  is the notice and wakes nothing; a passing run and a user message
  each reset the count; the trigger goes through the queue and the
  budget like a message;
- deleting the user removes every row this piece adds.

`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test -p nanode-control`, `cargo test -p nanode-fakes` pass.

## Must not

- Touch `terminals`, `secrets`, `client_ws.rs`, `crates/nanode-daemon`.
- Link anything on the strength of a URL parameter.
- Keep a GitHub user token, or put one in a log or an error.
- Put text from a CI log or a payload anywhere in a trigger except where
  `webhooks.md` puts it.
