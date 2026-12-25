# Deploy with your own keys

This has run on real Supabase, Railway, Daytona and Anthropic accounts
since 2026-12-04, once each by hand
([reports/real-services-2026-12-04.md](history/reports/real-services-2026-12-04.md));
the GitHub App and Apple push have still run against fakes only.
[NEEDS_FROM_OWNER.md](../NEEDS_FROM_OWNER.md) is the full list and says what
each item blocks; [.env.example](../.env.example) lists every setting.

> **Before you put real keys in, read this.**
>
> - **Whoever can sign in to your Supabase project can use Nanode on your
>   sandbox account.** In the Supabase project, turn off
>   open sign-ups and anonymous sign-ins. Set `NANODE_ALLOWED_USERS` to the
>   emails or user ids allowed in, comma-separated; the service does not
>   start without it (`*` lets in anyone who can sign in, anonymous
>   sign-ins excepted). An email entry is only as good as Supabase's
>   confirmation of it: keep "Confirm email" on, or list user ids. The
>   whole service runs at most `NANODE_MAX_SANDBOXES` machines at once
>   (default 20; 0 means no cap; at the cap a thread waits), and give each
>   user budgets (`nanode settings set monthly_budget_usd_micros 50000000`
>   is $50 a month; `thread_budget_usd_micros` is per thread; 0 means none).
> - **The agent asks before nothing but a push to a repository's default
>   branch**: that push is the one thing the control plane holds until you
>   approve. A branch the agent pushes runs that repository's own CI, with
>   whatever secrets and token permissions the repository gives its
>   workflows. The agent also holds every secret you stored in Nanode, and
>   has open internet access. So protect the default branch, give workflows
>   a read-only `GITHUB_TOKEN` by default, and do not store production
>   credentials as Nanode secrets.

| Account | Why | Cost (from the vendors' documentation, read 2026-12-04; the page is named where it matters) | Variables |
|---|---|---|---|
| Supabase project | Sign-in, Postgres, Storage for capsules and videos | Free: 1 GB of Storage and **at most 50 MB per file** (Supabase's "File limits" page), while Nanode stores a capsule or a video of up to 512 MiB, so on Free any larger than 50 MB fails to save; a Free project is paused after 7 days of low activity. Pro: $25 a month per organisation, with $10 of compute credits (one Micro instance); 100 GB of Storage included, then $0.021 per GB-month; files up to 500 GB, once the project's file-size limit is raised above 512 MiB (Supabase's "Billing on Supabase" and "File limits" pages) | `SUPABASE_URL`, `DATABASE_URL` (the session pooler, port 5432); for Storage `S3_ENDPOINT`, `S3_REGION`, `S3_BUCKET`, `S3_ACCESS_KEY_ID`, `S3_SECRET_ACCESS_KEY` (the service starts without these five, but then nothing is saved: a thread's work lives only as long as its machine, and there are no videos); `SUPABASE_SECRET_KEY` (optional: lets account deletion remove the sign-in too) |
| Daytona | One machine per thread: a VM (class `linux-vm`, the default), or a container if the account has no VM quota (decision 0021; see [security.md](security.md) for what a container gives up) | $200 of free compute; 2 vCPU and 4 GiB is about $0.17 an hour running ($0.0504 per vCPU-hour, $0.0162 per GiB-hour, Daytona's pricing page; a separate VM price is not published), paused costs disk only. **No spend cap**: Daytona's billing page documents a prepaid wallet with optional automatic top-up, and no cap or budget alert; with automatic top-up off, the balance is the limit (inferred, not stated). Tier 1 (a verified email): 10 vCPU and 10 GiB of memory in the tier table of Daytona's limits page, 20 GiB in the same page's second table; at 4 GiB per machine, 10 GiB runs **two** machines at once. Quotas are counted per sandbox class and per region, and Daytona's troubleshooting page speaks of "a tier upgrade for VM access", so which tier gives VM quota is not stated: the dashboard's Limits page shows it. A custom domain for the control plane needs Tier 3 ($500 top-up) | `DAYTONA_API_KEY`; `DAYTONA_SNAPSHOTS` (required: the snapshot you make from Nanode's sandbox image, see "The sandbox image" below; Daytona's stock snapshots do not contain Nanode's daemon); `DAYTONA_TARGET` (the snapshot's region, `us` or `eu`); `DAYTONA_SANDBOX_CLASS` (`linux-vm`, the default, or `container`; every snapshot must be of that class, and any other value stops the service at start); `NANODE_MAX_SANDBOXES` and `DAYTONA_POOL` set to what the account holds (the default of 20 machines is far above Tier 1). `DAYTONA_ORGANIZATION_ID` is not needed: "An API key belongs to one organization" (Daytona's API keys page); the organisation id is for signing in with a JWT token (Daytona's configuration page) |
| Anthropic | Anthropic's models, in Anthropic's Claude Code, on each user's own Claude plan or API key; the server holds no Anthropic key (decision 0033) | Paid by each user (Opus 5.5 on a key: $4 per million input tokens, $20 per million output) | `ANTHROPIC_ALLOWED_MODELS` (see "Anthropic's models run in Claude Code" below) |
| OpenAI (optional) | OpenAI's models, on each user's own key or ChatGPT plan; the server holds no OpenAI key | Paid by each user | `OPENAI_ALLOWED_MODELS`, `NANODE_CHATGPT_SIGN_IN` (see "Model accounts" below); `OPENAI_BASE_URL` and `OPENAI_AUTH_URL` only for tests |
| GitHub App (yours) | Clone, push, pull requests, CI webhooks | Free | `GITHUB_APP_ID`, `GITHUB_APP_CLIENT_ID`, `GITHUB_APP_CLIENT_SECRET`, `GITHUB_APP_SLUG`, `GITHUB_APP_PRIVATE_KEY`, `GITHUB_WEBHOOK_SECRET` |
| Railway | Hosts the control plane | Hobby plan $5 a month, including $5 of usage. The Free plan's services always sleep when idle (Railway's plans page), which stops the control plane's own timers, so it does not suit | `PUBLIC_BASE_URL` (the service's `https://<name>.up.railway.app` address), `PORT` |
| Apple Developer (optional) | Push notifications | A paid membership | `APNS_TEAM_ID`, `APNS_KEY_ID`, `APNS_PRIVATE_KEY`, `APNS_TOPICS` |
| None | Who may use the service | Free | `NANODE_ALLOWED_USERS` (see above), `NANODE_MAX_SANDBOXES` |
| None | Nanode's own keys | Free | `DAEMON_TOKEN_SIGNING_KEY`, `PROXY_TOKEN_SIGNING_KEY`, `CRON_SHARED_SECRET` (each `openssl rand -base64 48`), `SECRETS_ENCRYPTION_KEY` (`openssl rand -base64 32`; keep a copy; required: users' model plans and keys are sealed with it, so no model runs without it) |

Where each value is found (checked against the vendors' documentation
on 2026-12-04 where a page is named; the dashboard's labels are written
from knowledge and not tried with a real account; these pages move):

- **Anthropic**: the Console, API keys.
- **Supabase**: the project's "Connect" button lists the connection
  strings (take the session pooler's, port 5432). The pooler's host can
  also be read from the Management API, `GET
  /v1/projects/{ref}/config/database/pooler` (the entry whose `pool_mode`
  is `session`); read it from there or the dashboard rather than writing
  it from the region, because the host's prefix (`aws-0-`, `aws-1-`, ...)
  differs between projects (inferred from the examples in Supabase's
  documentation). The database password is the one you chose when you
  made the project; it can be set again in the dashboard or by API (`PATCH
  /v1/projects/{ref}/database/password`, Supabase's Management API
  reference), with no downtime. Project Settings, API Keys has the
  publishable and the secret key (the Management API lists them too).
  The S3 access keys are made **only in the dashboard**: Storage,
  Configuration, S3, "New access key" (Supabase's S3 authentication page;
  no Management API call for them was found). The same page shows the S3
  endpoint and the region. Create one **private** bucket in Storage and name it in
  `S3_BUCKET`; on Pro, raise the project's file-size limit above 512 MiB
  (Storage settings, or `PATCH /v1/projects/{ref}/config/storage` with
  `fileSizeLimit`). Authentication, Sign In / Providers has "Allow new
  users to sign up", "Allow anonymous sign-ins" and, under Email,
  "Confirm email"; keep email sign-in on, because `nanode login` signs in
  with an email and a password. Sign-in tokens: a new project signs them
  with an asymmetric key (Supabase's "JWT signing keys" page), and Nanode
  checks them against the project's key set, accepting **ES256 or RS256
  only**. Check that the signing key is one of those (the `alg` of the
  keys at `https://<ref>.supabase.co/auth/v1/.well-known/jwks.json`); a
  token signed with an EdDSA key, which Supabase also offers, is refused. Leave
  `SUPABASE_JWT_SECRET` unset: it is only for a project that still signs
  with the legacy shared secret.
- **Daytona**: the dashboard's API Keys page. The key needs
  `write:sandboxes`, `delete:sandboxes` and `write:snapshots` (inferred
  from the calls Nanode makes; reads are always allowed). A snapshot
  is made from an image in a registry Daytona can pull from: a public
  image needs no credentials, a private registry is added under
  Registries (for ghcr.io, a GitHub user name and a token with
  `read:packages`).
- **GitHub App**: made from the manifest (below), GitHub returns every
  value once. Made by hand, its settings page shows the App ID and the
  Client ID and has "Generate a new client secret" and "Generate a
  private key" (a `.pem` file). The slug is the last part of the App's
  public address, `https://github.com/apps/<slug>`.
- **Apple**: Certificates, Identifiers & Profiles, Keys (an APNs key);
  the team id is in Membership details.

Then:

```text
cp .env.example .env      # .env is ignored by git; fill it in
chmod 600 .env
scripts/setup.sh          # checks .env with nanode-control --check-config
scripts/setup.sh --start  # starts the control plane here, against the real services
```

With a `.env`, `scripts/setup.sh` refuses to run unless git ignores it,
runs `nanode-control --check-config` (one line per feature: configured,
missing with the variable names, or malformed, never a value), and names
the item of `NEEDS_FROM_OWNER.md` that supplies each missing value. It
applies nothing to a database and starts nothing until `--start`.
**`--start` on your own computer is a check, not a deployment:** it shows
that the service boots with your settings and applies the migrations to
your database, but a thread's machine has to reach `PUBLIC_BASE_URL`, and
a Daytona sandbox cannot reach a laptop. Real threads need the control
plane on a public address ("The control plane's image" below). It
reads `.env` as `NAME=value` lines and never runs it as shell; the header
of `scripts/setup.sh` says which quoting it accepts, and a line it cannot
read is named by its number and the kind of thing wrong with it (for
example "space around the =" or "unbalanced quotes"), never by its
content.
`scripts/setup.sh --fake` runs the fake stack even when a `.env` exists.
Keys that are PEM files (`GITHUB_APP_PRIVATE_KEY`, `APNS_PRIVATE_KEY`) go
on one line with `\n` for each newline.

The `nanode` client reads its own three settings from its environment:
`NANODE_URL` (the control plane's address), `SUPABASE_URL` and
`SUPABASE_PUBLISHABLE_KEY` (the project's publishable key, which is
public by design; the control plane does not read it).

**The GitHub App.** It needs: webhook active at
`<PUBLIC_BASE_URL>/v1/webhooks/github` with a secret
(`GITHUB_WEBHOOK_SECRET`); repository permissions Contents read and
write, Pull requests read and write, Actions read, Metadata read; events
Pull request and Workflow run; "Request user authorization (OAuth) during
installation" on, with `<PUBLIC_BASE_URL>/v1/github/callback` as its only
callback URL and a client secret (`GITHUB_APP_CLIENT_SECRET`); "Expire
user authorization tokens" on; and a private key. The source of these
settings is [contracts/webhooks.md](contracts/webhooks.md).
Register it either from the manifest below, where GitHub generates the
client secret, the private key and the webhook secret and returns them
once, or by hand (Settings, Developer settings, GitHub Apps), where you
choose the webhook secret and generate the other two.

**The GitHub App from its manifest.**
[docs/github-app-manifest.json](github-app-manifest.json) holds the
settings above in the form of GitHub's App manifest ("Registering a GitHub
App from a manifest" in GitHub's documentation). It has two placeholders:
`PUBLIC_BASE_URL` (the control plane's address, with no trailing slash)
and `OWNER` (in the App's name, which must be unique on GitHub and at
most 34 characters). Its `redirect_url` is `/healthz`, which only serves
to show GitHub's `code` in the browser's address bar. `public: false`
means the App can be installed only on the account that registers it, so
register it under the account or organisation that owns the repositories.

1. Make a page that posts the manifest to GitHub, and open it in a
   browser signed in to GitHub (for an organisation, use
   `https://github.com/organizations/<org>/settings/apps/new` as the
   action):

   ```text
   state=$(openssl rand -hex 16); echo "$state"
   sed -e 's#PUBLIC_BASE_URL#https://<name>.up.railway.app#g' -e 's#OWNER#<you>#' \
     docs/github-app-manifest.json | jq -c . | python3 -c 'import html, sys
   print(f"<form method=post action=\"https://github.com/settings/apps/new?state={sys.argv[1]}\">"
         f"<input type=hidden name=manifest value=\"{html.escape(sys.stdin.read().strip())}\">"
         "<button>Register the Nanode App</button></form>")' "$state" > nanode-app.html
   ```

2. Press the button, then "Create GitHub App" on GitHub's page. GitHub
   sends the browser to `<PUBLIC_BASE_URL>/healthz?code=...&state=...`.
   Check that `state` is the one printed above, and copy `code`. GitHub
   allows one hour for the whole flow.
3. Turn the code into the App's values. GitHub's example of this call
   sends no `Authorization` header. The answer holds secrets: keep it in a
   file only you can read, and delete it once the values are stored.

   ```text
   (umask 077; curl -fsS -X POST -H 'Accept: application/vnd.github+json' \
     https://api.github.com/app-manifests/<code>/conversions > app.json)
   jq -r '"GITHUB_APP_ID=\(.id)\nGITHUB_APP_SLUG=\(.slug)\nGITHUB_APP_CLIENT_ID=\(.client_id)"' app.json
   ```

   The other three come from the same file: `client_secret` is
   `GITHUB_APP_CLIENT_SECRET`, `webhook_secret` is `GITHUB_WEBHOOK_SECRET`,
   and `pem` is `GITHUB_APP_PRIVATE_KEY` with each newline written as `\n`
   (`jq -r '.pem | gsub("\n"; "\\n")' app.json`). Put them into the
   service's variables without printing them, then `shred -u app.json`.
4. In the App's settings, check what a manifest cannot set: user access
   token expiry shows as on (GitHub's default for new Apps), webhook SSL
   verification is on, and, if `webhook_secret` came back empty, set a
   webhook secret there and the same value in `GITHUB_WEBHOOK_SECRET`.
   Then install the App on the repositories Nanode may work on.

**Model accounts.** The operator holds no model key (decision 0033):
every model call runs on the plan or API key of the user who makes it,
which they connect in the app's settings (decisions 0031 and 0033). For
each provider a user may connect a plan (a Claude plan, or a ChatGPT
sign-in) and an API key at once: the plan pays first, and the key takes
over while the plan is used up. A user with neither for a provider
cannot run its models. Their plans and keys are sealed with
`SECRETS_ENCRYPTION_KEY`, which the service does not start without.

- There is no `ANTHROPIC_API_KEY` any more. One still set is ignored, and
  `--check-config` says so: unset it. If you ran on it, connect the same
  key in Settings, on the provider's page as your own; until then your threads stop at
  their next model call with `model_account_missing`.
- `OPENAI_ALLOWED_MODELS` lists the OpenAI models users may choose
  (default `gpt-6.3-astra,gpt-6.2-sol,gpt-6.1-terra,gpt-6-luna`).
- `NANODE_CHATGPT_SIGN_IN` (`on` or `off`, default `off`) offers "Sign in
  with ChatGPT". **Turn it on only for a server you run for yourself.**
  OpenAI's open-source terms for Sign in with ChatGPT cover a host the
  user runs for themselves; a server many people use needs OpenAI's
  approval first (https://openai.com/form/sign-in-with-chatgpt-interest/).
  Calls on a plan count against the plan's own limits
  (https://chatgpt.com/settings/usage) and cost the ledger nothing. When
  OpenAI says the plan is used up, the call goes on on the user's OpenAI
  key, if they connected one, until the plan resets.

**Anthropic's models run in Claude Code.** Every thread on one of
Anthropic's models runs Anthropic's unmodified Claude Code, pinned in the
sandbox image (decision 0032): on the user's Claude plan, then on their
own Anthropic API key. There is no setting to turn it off. Read before
offering Anthropic's models:

- **A hosted operator must accept Anthropic's Commercial Terms.**
  Claude Code's legal page says that "preinstalling or running Claude
  Code in your products or services (e.g. in hosted sandboxes or other
  agent infrastructure) requires agreeing to our Commercial Terms of
  Service" (code.claude.com/docs/en/legal-and-compliance, as quoted in
  decision 0032). An operator who does not accept them offers no
  Anthropic models: set `ANTHROPIC_ALLOWED_MODELS=none` and
  `NANODE_DEFAULT_MODEL` to an OpenAI model. Both are needed: the
  default model is offered whatever the lists say.
- **The server never pays for Claude Code.** The same page: "Customers
  may not pay for, resell, or intermediate Claude usage on their end
  users' behalf." So a thread runs on the user's plan, then on the
  user's own Anthropic API key; with no key, their turn ends until the
  plan resets. The server holds no key of its own to pay with
  (decision 0033).
- **An open question: storing setup tokens.** The user pastes the token
  `claude setup-token` prints, as GitHub Actions keeps it, and the
  server keeps it sealed and gives it only to the user's own machines.
  Whether keeping it on the operator's server counts as "storing" a
  session token, which the legal page forbids third parties, is not
  answered there; an open issue asks the same question
  (github.com/anthropics/claude-code/issues/115817). Until Anthropic
  answers, offer Anthropic's models only on a server you run for
  yourself, or with Anthropic's say-so.
- Plan calls go from the machine to Anthropic: the ledger records none
  of them, and usage is the plan's to show.
- Leave `ANTHROPIC_ALLOWED_BETAS` unset. Its default is the betas Claude
  Code 2.1.346 sends whose cost the meter can read (daemon-protocol.md,
  Model proxy); a shorter list drops some of them, a longer one lets
  through betas Nanode cannot price.
- **Deploy order.** Make the sandbox snapshot from an image with Claude
  Code and the matching `nanoded` (The sandbox image, below), and only
  then deploy the control plane, with `DAYTONA_SNAPSHOTS` naming it. A
  thread made on one of Anthropic's models in between would start in a
  machine that cannot run Claude Code.
- **Going back.** Do not put back a control plane from before decision
  [0038](decisions/0038-session-log-in-segments.md) once this one has run.
  It does not know a session log stored in segments. A sleeping thread with a
  long log (over 4 MiB) then fails to wake, because its restore is refused;
  and once such a thread writes another capsule, the sealed segments of the
  ones before are deleted after 24 hours. An older sandbox image refuses a
  capsule in segments too.

**The migrations.** The control plane applies `supabase/migrations/` to
`DATABASE_URL` itself when it starts (recorded in `_sqlx_migrations`);
there is no separate command. On a plain Postgres (not Supabase) the
`auth` schema they expect must exist first: `supabase/local/auth.sql`
creates a stand-in, for development only.

**The scheduled jobs.** While it is up, the control plane runs its
reaper every ten seconds and its sweep a minute after start and then
hourly. So that sleeping threads still move to cold when the service
itself sleeps, `scripts/install-cron.sh` creates the Supabase Cron jobs
that call `POST /internal/cron/tick` (every minute) and
`POST /internal/cron/sweep` (hourly) with `CRON_SHARED_SECRET`; each
route starts its work and answers 202 at once. Run it, with psql 16 or
newer, once the control plane has its public `https` address. It reads
three settings from its environment, and from `.env` only when asked:

```text
DATABASE_URL='postgres://…' PUBLIC_BASE_URL='https://…' CRON_SHARED_SECRET='…' scripts/install-cron.sh
scripts/install-cron.sh --env-file .env    # reads .env as setup.sh does and takes only those three
```

**The control plane's image.** `scripts/build-control-image.sh` builds
`images/control/Dockerfile` (the release binary on a small base with no
shell, as a non-root user; about 65 MB) and checks it. Railway builds from
that Dockerfile, from the repository root: point a Railway service at this
repository, set `RAILWAY_DOCKERFILE_PATH=images/control/Dockerfile` (or
`dockerfilePath` through Railway's API, `serviceInstanceUpdate`) and the
variables of your `.env` on the service, set its health check path to
`/healthz`, and set `PUBLIC_BASE_URL` to the address Railway gives it
(`https://<name>.up.railway.app`, made in the service's networking
settings or by the API's `serviceDomainCreate`). The Dockerfile has no cache mount, because Railway
accepts one only with the service's id written into it (Railway's
"Dockerfiles" page). Its dependencies are a layer of their own instead: a
builder that kept its layers compiles only Nanode's crates after a change
to the code. Whether Railway's keeps them between deploys was not checked. The
service listens on `0.0.0.0` and the `PORT` Railway passes
(`NANODE_BIND_ADDR` changes the address). On Daytona's Tier 1 or 2 keep
that `*.up.railway.app` address: sandboxes there may only reach listed
hosts. Daytona's list (the `sandbox-network-whitelist` repository,
2026-12-01) has `railway.app` and `*.railway.app`; the file's header says
a wildcard matches subdomains at any depth, but one of its own entries
says the opposite, so the first sandbox that reaches the control plane is
what confirms `<name>.up.railway.app` is allowed. Railway cuts an HTTP
request after 15 minutes, or after 5 minutes with no data, and a request
body must finish uploading within 5 minutes; WebSockets are exempt
(Railway's "Specs and limits" page).

**The sandbox image.** `scripts/build-sandbox-image.sh` builds
`images/sandbox/Dockerfile` (Ubuntu 24.04, the toolchains, the pinned
harness, `nanoded`, the desktop programs, Chromium, ffmpeg; the users
`daytona` and `agent`) for `linux/amd64`, the architecture Daytona runs,
and checks its layout. Daytona makes a VM snapshot only from an image in
a registry or a snapshot of a sandbox, not from a Dockerfile, and the
image's reference needs a tag or a digest other than `latest`, `lts` or
`stable` (Daytona's snapshots page). Two steps:

1. The workflow [.github/workflows/sandbox-image.yml](../.github/workflows/sandbox-image.yml)
   runs that script on each push to `main` that changes what the image is
   built from (or by hand, "Run workflow"), and pushes the image to
   `ghcr.io/<owner, lower case>/nanode-sandbox:<full git sha>`. Its run's
   summary shows the reference and its digest. A new package on ghcr.io
   is private: make it public in the package's settings, or add ghcr.io
   under Daytona's Registries with a token that has `read:packages`.
2. `scripts/daytona-snapshot.sh <image reference> [name]` makes the
   snapshot from it: class `linux-vm` (or `container`, run with
   `DAYTONA_SANDBOX_CLASS=container`, which then also goes on the
   control plane), 2 vCPU, 4 GB memory and 8 GB disk
   (Nanode's `medium` size; Daytona sizes a machine from its snapshot,
   and the CLI's defaults are 1/1/3), in the region `DAYTONA_TARGET`
   names (`us` or `eu`; unset, the organisation's default). It reads
   `DAYTONA_API_KEY` from the environment and never prints it, waits
   until the snapshot is active, and prints the line to set, for example
   `DAYTONA_SNAPSHOTS={"default":{"medium":"nanode-vm-0123456789ab"}}`.
   If the build fails it prints Daytona's reason and the build logs.
   Sandboxes must be made in the snapshot's region, so give the control
   plane the same `DAYTONA_TARGET`.

`DAYTONA_SNAPSHOTS` is required with the Daytona provider: Daytona's own
snapshots have no `nanoded`, so the control plane does not start without
it, and `--check-config` names it missing on its sandbox line. (Daytona's
v0 command line, now named `daytona-v0`, has `snapshot push`, but it has
no sandbox class option and so makes a container snapshot, which Nanode
refuses unless `DAYTONA_SANDBOX_CLASS=container`.)
