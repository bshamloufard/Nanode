# Needed from the owner

Everything the build needs from you, why, and what it blocks, in one list.
The backend is built, and since 2026-12-04 it runs on real Supabase,
Railway, Daytona and Anthropic accounts (see "Where things stand"). No
GitHub App or Apple service has been called, and most of the tests still
pass **against fakes only**.
Give secrets as environment variables (Railway's variables, or a local
`.env` that is never committed), never in the repository or in a chat.
`nanode-control --check-config` tells you which are missing or malformed
without printing any value.

This list is written to the owner of this repository. Someone else
deploying their own Nanode can read "you" as themselves; items 5 and 23
(this repository's pull requests) and the offers to do things through
the owner's connected accounts are not theirs.

## Where things stand (2026-12-04, after the first real run)

**The backend runs on your real accounts.** The service is up on Railway
(`https://nanode-control-production.up.railway.app`), and real threads
have run end to end through it on Daytona container sandboxes with the
command-line client: a plain answer, a turn using tools, a turn using the
browser, an idle thread stopped and woken again. The record, with what it
found and what has still never run for real, is
[docs/history/reports/real-services-2026-12-04.md](docs/history/reports/real-services-2026-12-04.md).
Each of those was done once, by hand. Everything not named there (the
GitHub App's features, the live view, terminals, restoring a cold
thread, push notifications) has still passed against fakes only.

Things to know:

- **Your sign-in exists**, for the one address you allowed, with a random
  password you do not have (needed item 1 below). New sign-ups are off.
- **Containers, not VMs** (your decision of 2026-12-04, decision 0021):
  weaker isolation than a VM, no pause with memory (an idle thread's
  processes and terminals end; its files are kept), and Chrome runs
  without its own sandbox.
- **Your Daytona tier is small for this.** Two machines run at once and
  three exist at once, running or stopped, because a stopped machine
  keeps its disk. After three threads a fourth waits until you delete one
  or one goes cold (three days by default; `nanode settings` can lower
  that to an hour). And a sandbox reaches only some hosts (GitHub, npm,
  PyPI and the like), so the agent's browser shows many pages unstyled or
  not at all.
- **A push to `main` deploys on Railway**, now that Railway has access to
  the repository.
- **GitHub's CI**: the suite used to fail there, a different test each
  run. The whole suite was run under a CPU limit until it was clean three
  times in a row, and what fell out was fixed
  ([pull request 14](https://github.com/bshamloufard/Nanode/pull/14)):
  four faults in the product and a dozen tests that waited a fixed time.
  Its check passed on GitHub (1,102 tests). One clean run is not proof;
  two tests named in that pull request failed once each under a harsher
  limit and were not explained. GitHub's runner turned out to have four
  cores, not two.

**The iOS app exists** (2026-12-04, `ios/`, on `main`). It signs in,
lists and starts threads, follows a thread through network cuts with no
gaps, shows the machine's screen and lets you take control, opens
videos, has a terminal, settings, GitHub linking and secrets, and
handles push. **All of it has passed against the fakes on a Mac only**
(`docs/history/reports/ios-phase-a-b.md`, `ios-phase-c.md`, `ios-phase-d.md`).
Phases A to D of the iOS plan are done and reviewed by a second agent;
**the last phase is yours**: it is fixes from your own use of the app.
On 2026-12-05 the app was signed with your Apple team and installed on
your iPhone, with `ios/Config/Local.xcconfig` (untracked) pointing at
the real service; no agent has seen it past the sign-in screen there,
so what works on the real service is known only to you.
What the app needs from you, none of which the build waited for:

- **To sign in:** the one account is the address in Supabase's user
  list, with the password you set (needed item 1). An agent must not
  type your password. To rebuild, see "On a phone" in docs/getting-started.md.
- **The name.** The design calls the app Tern; the app is built as
  Nanode with the bundle id `dev.nanode.app`. Say which it is. The
  bundle id has to be listed in `APNS_TOPICS` (item 9).
- **The push key** (item 9), for real pushes. Your Apple developer
  team is set in `Local.xcconfig`, and the phone build carries the push
  entitlement.
- **`NANODE_APP_LINK_URL=nanode://github-link`** on the service, with
  the GitHub App (item 12): it is the address the linking page hands the
  code back to. Without it the page only shows the code to paste.
- **A new sandbox snapshot** when convenient: a daemon fix made on the
  iOS branch (item ids repeating across turns when a model answer has no
  id) reaches real sandboxes only with one.
- **To decide, later:** taking control of the desktop stays with you for
  up to an hour if the app is killed while you hold it (the server ends
  a live view only at its expiry). The app hands back the next time it
  runs; a server that ended a live view a minute after its last
  connection closed would close the gap.

What is needed from you now, in order:

1. **Set your own password**, when you want to sign in yourself. In
   Supabase, SQL Editor, run this with your address and a password of
   your own in place of the words in capitals:
   `update auth.users set encrypted_password =
   extensions.crypt('YOUR PASSWORD', extensions.gen_salt('bf'))
   where email = 'YOUR ADDRESS';`
   Then `nanode login --email <your address>` asks for it.
2. **A Daytona key with no expiry** (item 1), if the one you pasted into
   Railway has an end date: the service stops making machines the day it
   ends.
3. **Decide about Daytona's limits**: stay on this tier and live with
   three threads at a time; or raise the tier (a paid step, yours to
   take), which would also open the web to the agent's browser; or tell
   me to make the service free the longest-idle machine by itself when it
   needs room (the thread stays, restored from its capsule when next
   used).
4. **The GitHub App** (item 12), one click from the manifest
   (`docs/github-app-manifest.json`; docs/deploy.md says how). Without it the
   agent cannot clone private repositories, push or open pull requests.
5. Later: the Supabase plan (item 7; on the free plan a file over 50 MB
   is refused), `CRON_SHARED_SECRET` (item 10), and the items of the iOS
   track.

## In what order (as first written)

1. **Decide item 5** (one false alarm of the secret scan). It is the only
   thing that keeps the seven phase pull requests unmerged.
2. **Create the accounts and keys**: items 7 (Supabase), 8 (Railway), 1 to
   3 (Daytona), 4 (Anthropic), 12 (GitHub App), 13 (encryption key), 16
   (who may use it) and 17 (the key that lets account deletion remove the
   sign-in). The README's "Run it with your own keys" walks through them.
3. **Let me, or anyone with the keys, run the checks** that turn "passes
   against fakes" into "works": items 1, 11, 19 and 21, and the lists
   under "What a real account must confirm" in each phase report.
4. **Before other people use it**: items 16 and 20.
5. **For the iOS track**: items 9 and 14, a Mac with Xcode, and
   [docs/ios/client.md](docs/ios/client.md).
6. **Decisions that can wait** (a default stands until you say
   otherwise): items 2, 6, 10, 15 and 22.

## The list

| # | What | Why | Blocks |
|---|---|---|---|
| 1 | **Decided 2026-12-04: container sandboxes** (decision 0021; see "Where things stand"). What remains of this item is a key with no expiry. As first found: **your Daytona account has no Linux VM sandboxes.** The key works, but the account's quota is for container sandboxes only (10 vCPU, 10 GiB, 30 GiB in region `us`: Daytona's Tier 1) and Daytona's VM snapshots are available to it in no region. Nanode asks for VM sandboxes (a thread's machine has its own kernel; the daemon runs as root and sets firewall rules). Either get Linux VM access from Daytona (their docs speak of "a tier upgrade for VM access" without naming the tier; Tier 2 is a card and a $25 top-up), or tell me to make Nanode accept container sandboxes, which is weaker isolation and must first be shown to work. Also: the key you gave expires on 2026-12-11 and cannot make other keys, so the deployed service needs a key of its own with no expiry, pasted into Railway's variables as `DAYTONA_API_KEY`. Original item: **A Daytona account and API key** (`DAYTONA_API_KEY`, and the organisation id if the key spans several), with a spend cap you are comfortable with | The provider check has only run against a fake Daytona that I wrote from Daytona's documentation. The fake encodes 34 guesses about how the real service behaves (listed in [docs/history/reports/phase-0.md](docs/history/reports/phase-0.md)); one run of `nanode-provider-check --provider daytona` against a real account confirms or corrects them in a few minutes and costs cents. The same account settles one security question the fake cannot: whether a process inside a Daytona VM can call Daytona's toolbox on a local port without credentials and so become root ([decision 0015](docs/decisions/0015-two-users-in-the-sandbox.md)). | Trusting the sandbox layer; real pause and resume timings |
| 2 | **A decision on the Daytona tier.** Tier 1 and 2 sandboxes can only reach a fixed list of hosts, which includes `*.railway.app`, `*.supabase.co` and `*.anthropic.com`. A custom domain for the control plane needs Tier 3 (a $500 top-up). Tier 1 also caps the account at 10 vCPU in total, which is five 2-vCPU sandboxes at once. | The daemon dials out from the sandbox to the control plane. On Tier 1 or 2 the control plane must stay on its `*.railway.app` address. The ten-thread exit test of phase 4 needs more than Tier 1's pool, or 1-vCPU sandboxes. | A custom domain; ten real threads in parallel |
| 3 | **A VM snapshot in the Daytona account** built from Nanode's image (the steps are in docs/deploy.md; a Daytona VM snapshot cannot be built from a Dockerfile, it is made from a registry image or by snapshotting a prepared sandbox) | Daytona decides VM or container, and the machine's size, from the snapshot. `DAYTONA_SNAPSHOTS` names it, and the control plane does not start without it. The adapter refuses to start on a snapshot that is not of class `linux-vm`. | Any real sandbox |
| 4 | **Changed 2026-12-12 (decision 0033): the server holds no model key.** Remove `ANTHROPIC_API_KEY` from Railway's variables (the service ignores it, and `--check-config` says so) and connect the same key on the app's Models page as your own; the checks below are then made on it. Before: **Yours, 2026-12-04:** paste it into Railway's variables as `ANTHROPIC_API_KEY` (the secure form of this session cannot hold a key for Anthropic's hosts, and the service needs it there anyway). Original item: **An Anthropic API key** (`ANTHROPIC_API_KEY`) | The model proxy adds it to the agent's calls. Before anything else it is used for one check: that the requests the Pi harness sends are accepted by `claude-opus-5-5` (decision 0010; so far only verified against a fake model server). A second check, added in phase 4: what Anthropic bills for an answer the agent stops reading part-way. Its documentation says such a request "is still charged" but not how much. Nanode charges an estimate for those calls and marks them, so they can be compared with a real bill. | Any real agent run; trusting budgets to the cent |
| 5 | **Done 2026-12-04: the secret scan's false alarms.** You said to do what is best. This session cannot delete a branch on GitHub, so the scan now passes over the findings by fingerprint (`.gitleaksignore`): each line excuses one finding in one commit and nothing else. There were two findings, not one: the made-up idempotency key of a test fixture in the old `phase-0-contracts` branch (commit `639c44e`; the commit this list named before was wrong), and this list's own earlier wording, which quoted that key. So deleting the branch, which this list offered as a fix, would not have cleared the pull requests after the second. Optional: delete the `phase-0-contracts` branch on GitHub; its first ignore line can then go. | The repository is public, so the scan stays strict for everything else. | Nothing now. |
| 6 | **A decision: may the agent be root inside its own VM?** Today it is not, so it cannot `apt-get install` a system package a repository needs; it can use npm, pip, cargo and the toolchains in the image. Giving it root is safe for other threads and for every key (none is in the sandbox), but the agent could then write into its own thread's event log without going through the harness, so the log would no longer be a guaranteed record of what it did. Reasoning in [decision 0015](docs/decisions/0015-two-users-in-the-sandbox.md). My recommendation: keep it as it is until a real repository is blocked by it. | It changes what the sandbox image and the daemon enforce. | Nothing now |
| 7 | **Mostly done 2026-12-04 by API** on the project `cdvgqkoxdboovkbrxixq` in your Supabase organization "nanode" (Free plan, us-east-2): new sign-ups off, anonymous sign-ins off, a fresh database password, a secret key named `nanode_control`, a private bucket `nanode`; the project signs tokens with ES256, which the service needs. **Still yours:** the two S3 access keys (dashboard, Storage, S3, "New access key"), pasted into Railway's variables as `S3_ACCESS_KEY_ID` and `S3_SECRET_ACCESS_KEY`; and a decision on the Pro plan ($25 a month): Free refuses any file over 50 MB, and a thread's saved work or a video can be larger. Original item: **A Supabase project for Nanode**, and from it: the project URL (`SUPABASE_URL`), the database connection string (`DATABASE_URL`), and S3 access keys for Storage with a private bucket (`S3_ENDPOINT`, `S3_REGION`, `S3_BUCKET`, `S3_ACCESS_KEY_ID`, `S3_SECRET_ACCESS_KEY`). Your Supabase account has no Nanode project yet. I can create it and apply the migrations through the connected Supabase connector if you say so (it asks you to confirm any cost first); the database password and the S3 keys only you can read, in the dashboard. | Sign-in, the database and capsule storage. The migrations have only run on a plain Postgres 16 with a stand-in for Supabase's `auth` schema, and the storage client only against a fake S3 written from Supabase's documentation. A real project settles five things listed in [docs/history/reports/phase-3.md](docs/history/reports/phase-3.md), among them whether Storage enforces the upload size a signed URL names (the capsule size limits depend on it) and whether a migration may create triggers on `auth.users`. Phase 4 adds a sixth: the meters and device registration lock the user's row in `auth.users`, which needs a privilege a hosted project may not give the control plane's database role. If it does not, the locking has to change before real use. | Any real deployment; trusting row-level security and the storage client |
| 8 | **Done 2026-12-04:** Railway project `nanode`, service `nanode-control`, address `https://nanode-control-production.up.railway.app`, on your Hobby plan, set never to sleep. Its variables were set from a shell without the values being shown. Original item: **A Railway project for the control plane** (or your say-so for me to create one through the connected Railway connector), with the settings above as its variables. | The control plane is one container; the plan hosts it on Railway, whose `*.railway.app` address Daytona's lower tiers allow (item 2). | Any real deployment |
| 9 | **An Apple push key**: the team id (`APNS_TEAM_ID`), the key id (`APNS_KEY_ID`), the `.p8` key (`APNS_PRIVATE_KEY`) and the app's bundle id (`APNS_TOPICS`). They come from an Apple Developer account, which is a paid membership and yours to buy. | The control plane sends a push when a turn ends, when the agent asks for approval, and when it produces a video or a pull request. This has only run against a fake of Apple's service written from Apple's documentation; how Apple answers a burst to one device, and how fast it may be sent to, are guesses listed in [docs/history/reports/phase-4.md](docs/history/reports/phase-4.md). | Real pushes; the iOS track |
| 10 | **A decision, optional: should the desktop run as a second user the agent cannot reach?** Today the desktop belongs to the agent. When you take control in the live view, the agent can still see the screen and what you type, and its browser keeps whatever you sign in to. Nanode says so in the client protocol and will ask the iOS app to warn before you type a secret. The alternative is a second desktop, run as another user, that only you see; it is a new feature with its own work (the agent could no longer show you its own browser there). | Decision [0018](docs/decisions/0018-screen-rules.md), rule 1. The security review of phase 5 called this out (S4). | Nothing. Without a decision it stays as it is, with the warning. |
| 11 | **One check on a real Daytona account**, which I will run once item 1 arrives: that the daemon can add its firewall rules inside a Daytona sandbox (it needs the `NET_ADMIN` capability and nftables in the sandbox's kernel). | On Daytona the daemon blocks the cloud metadata addresses itself, and refuses to start the agent if it cannot. If Daytona's sandboxes do not allow the rules, every thread would fail with a notice saying so, and we would need Daytona's own network setting instead. | Nothing until item 1. Then it is the first thing checked. |
| 12 | **A GitHub App registered for Nanode** (free; in your GitHub account or an organization's), set up as `docs/contracts/webhooks.md` lists under "What the App must be configured with", and from it: `GITHUB_APP_ID`, `GITHUB_APP_CLIENT_ID`, `GITHUB_APP_CLIENT_SECRET`, `GITHUB_APP_SLUG`, `GITHUB_APP_PRIVATE_KEY` and a webhook secret you choose (`GITHUB_WEBHOOK_SECRET`). The App's callback URL is `{PUBLIC_BASE_URL}/v1/github/callback` and its webhook URL `{PUBLIC_BASE_URL}/v1/webhooks/github`; both need the control plane's public address (item 8) first. | Everything Nanode does on GitHub goes through this App: cloning and pushing through the git proxy, opening pull requests, the linking page, and the webhooks that wake a thread when CI fails. All of it has only run against a fake GitHub that I wrote from GitHub's documentation. | Real repositories. Until then tests use the fake. |
| 13 | **Done 2026-12-04:** generated and set in Railway's variables (`SECRETS_ENCRYPTION_KEY`). Copy it from there to somewhere safe. Original item: **A key for encrypting your users' secrets**: 32 random bytes in base64 (`SECRETS_ENCRYPTION_KEY`; `openssl rand -base64 32` makes one). Keep a copy somewhere safe: without it the stored secrets cannot be read. | Secrets you give your agents (API keys and the like) are stored encrypted under this key, which is kept out of the database. | Storing secrets. Without it the secrets routes answer `unavailable` and everything else works. |
| 14 | **For the iOS track: sign-in methods switched on in the Supabase project** (item 7), at least Sign in with Apple with the app's bundle id, which needs the Apple Developer account of item 9. | The app signs users in through Supabase Auth and the control plane checks the tokens it issues. The backend has only run against a fake of Supabase Auth with email and password. | Signing in on a phone. Not needed for anything in this repository. |
| 15 | **A decision: should the user's own terminals run as a second user, apart from the agent's?** Today every terminal in a thread's machine runs as the agent's user, so the agent can see what you type in "Terminal 1" and change how its shell behaves (it owns the shell's start-up files and history). That is what lets your terminal use the same tools, checkout and environment as the agent, and the contracts and the iOS handoff now say it plainly. A second user would hide your typing from the agent but needs a shared group on the workspace and its own copy of the environment. Same question as item 10 for the desktop. | The phase 6 security review (S4) raised it; it is a product choice, not a bug. | Nothing. The default (one user, stated to the user) stands until you say otherwise. |
| 16 | **Half done 2026-12-04:** new sign-ups and anonymous sign-ins are off in the Supabase project. **Still yours:** tell me the email address or addresses that may use Nanode. Original item: **Who may use your Nanode**: the emails or user ids for `NANODE_ALLOWED_USERS` (required; `*` means anyone who can sign in), and, in the Supabase project of item 7, **open sign-ups and anonymous sign-ins switched off** unless you mean to run a public service. | Every signed-in user spends your Anthropic and Daytona money. Supabase projects allow anyone to sign up by default, so before this phase anyone who found the address could have used your keys (finding H1 of the [security pass](docs/history/reports/phase-7/security-pass.md)). The control plane now refuses to start without the list and answers everyone else 403. | Starting the service at all. For local use `scripts/setup.sh` sets it for the dev user. |
| 17 | **Done 2026-12-04:** set in Railway's variables from the key `nanode_control`. Original item: **Supabase's secret key** (`SUPABASE_SECRET_KEY`, the `sb_secret_…` key from the project's API settings), as a variable of the control plane only. | Deleting an account (`DELETE /v1/me`, which the App Store requires of an app with sign-in) ends by deleting the sign-in user, and only this key may do that. It is used for that one call. Without it everything else of the account is still deleted and the client is told that the sign-in remains. `--check-config` shows it on its "account deletion" line. Only run against a fake of Supabase's admin API. | Complete account deletion |
| 18 | **Optional: run `scripts/install-cron.sh` once** against the Supabase project (it needs psql 16 or newer, `DATABASE_URL`, an `https` `PUBLIC_BASE_URL` and a `CRON_SHARED_SECRET` of at least 32 bytes), or tell me to. | The control plane runs its own clean-up timers while it is awake. If you let Railway put the service to sleep when idle, these two Supabase Cron jobs wake it so that idle machines are still paused and deleted data is still removed. The script has only run against a plain Postgres with a stand-in for `pg_cron` and `pg_net`. | Clean-up while the service sleeps |
| 19 | **A second check on a real Daytona account** (with item 11, once item 1 arrives): from the agent's user inside a sandbox, try Daytona's in-machine ports (2280, 22220, 22222, 33333) on every address, IPv6 included, and confirm they are refused; and try the two routes the rule cannot cover (Daytona's preview address for port 2280 of the sandbox itself, and the gateway address's listening ports). The steps are in [docs/history/reports/phase-7.md](docs/history/reports/phase-7.md) under "What a real account must confirm". | Daytona runs a toolbox inside every sandbox that executes commands as root for whoever can reach it. The daemon's firewall now refuses the agent those ports and will not start the agent if it cannot (finding H2). The port list was read from Daytona's source (v0.190.0), not observed, and the block has only run in a local container. If it does not hold, the agent can become root in its own VM: no key is there to steal, but the event log would stop being a trustworthy record (item 6). | Trusting the agent's confinement on Daytona |
| 20 | **On GitHub, for every repository you link**: protect the default branch, and set the workflow token's default permissions to read-only (Settings, Actions, General). | Nanode holds only a push to the default branch for your approval. A branch the agent pushes runs that repository's CI like anyone's branch, with whatever secrets its workflows use, and Nanode cannot see or stop that (finding M2). These two settings are GitHub's own guard. | Nothing in the build. It is what makes linking a repository with deploy secrets safe. |
| 21 | **One check on the real Railway deployment** (I run it once item 8 exists): that `NANODE_TRUSTED_PROXY_HOPS` has the right value there. The README says 2, from Railway's documentation; it was never observed. | The request limit for callers without a token counts per network address, which the control plane reads from the `X-Forwarded-For` header, counted from the right. Too low and everyone shares one limit; too high and a caller can forge their address. Signed-in users are limited per user and are not affected. | Trusting the per-address limit |
| 22 | **A decision on one line of the plan**: "deploying or spending money needs approval". As built it is a rule the agent is told to follow and asks you about, not one Nanode can enforce: an agent with a deploy token in its secrets and a shell can deploy without asking (finding M3). Only a push to a default branch is enforced by the control plane. Options: **(a)** accept it as stated (it is now written down in decision [0020](docs/decisions/0020-who-may-use-it-and-what-is-enforced.md), the events contract and the README); **(b)** have me design real enforcement: secrets that are released per approval, or an outbound allowlist per thread. That is new work of about a phase. | The plan's security list reads as if this were enforced. I did not want to change the plan's wording or build something that large unasked. | Nothing. (a) stands until you say otherwise. |
| 23 | **Done 2026-12-04:** all seven are merged and `main` holds everything. Pull request 5 was merged with its build check red: one daemon test (`the_input_mark_survives_sigkill_of_the_daemon`) failed once on GitHub's runner on that branch, having passed there the day before and on the later branches; it was looked into by someone who did not write it, and it was a fault in that branch's test, not in the daemon: the test killed the daemon the moment `turn.started` arrived and expected the input's mark to be on disk already, which the contract does not promise (events.md, guarantee 12: an input the daemon had not yet recorded is delivered again). It was reproduced on demand (10 of 40 runs on one loaded core; 10 of 10 with a delay put in). Phase 5 had already corrected the test, so `main` was never affected. Still untested on `main`: the window itself, a daemon dying between `turn.started` and the mark. More tests failed on GitHub's runner in the same way (a fixed wait that a slow machine overruns); they were hunted down together in [pull request 14](https://github.com/bshamloufard/Nanode/pull/14). Original item: **The pull requests, merged in order** once item 5 is decided: [2](https://github.com/bshamloufard/Nanode/pull/2), [3](https://github.com/bshamloufard/Nanode/pull/3), [4](https://github.com/bshamloufard/Nanode/pull/4), [5](https://github.com/bshamloufard/Nanode/pull/5), [6](https://github.com/bshamloufard/Nanode/pull/6), [7](https://github.com/bshamloufard/Nanode/pull/7) and [8](https://github.com/bshamloufard/Nanode/pull/8). Each is based on the one before, so merging them in order needs no rebase. I will merge them myself as soon as the check is green or you choose (c) of item 5. | You asked for one pull request per phase, merged by me when the phase's test passes. Every phase's test passes (against fakes); the one red check is the false alarm of item 5. | `main` holding the work. All of it is on the branch `phase-7-finish` meanwhile. |
| 24 | **For the iOS track: a Mac with Xcode and an iPhone**, which this cloud session does not have. | Phase 2 (the app) and the app's screens of phases 5 and 6 were out of scope here. [docs/ios/client.md](docs/ios/client.md) is written for whoever builds them: the contracts, the socket algorithm, each screen's data, the exit tests the app owns, and what the backend relies on the app to get right. | The app |
| 25 | **Bring your own model account** (decisions 0031 and 0033): (a) the server's Anthropic key is gone (decision 0033): every user, you included, connects their own key or plan on the Models page; `SECRETS_ENCRYPTION_KEY` is required. (b) To let yourself use your ChatGPT plan, set `NANODE_CHATGPT_SIGN_IN=on`, but only while the server is yours alone: OpenAI's open-source terms for Sign in with ChatGPT cover a host the user runs for themselves, and a service other people sign in to needs OpenAI's approval first (https://openai.com/form/sign-in-with-chatgpt-interest/). (c) One real run with your own OpenAI key and one with your ChatGPT plan, which I can do with you: connect each in the app, run a turn on an OpenAI model, and check the ledger and the plan's usage page. (d) Once, a ChatGPT plan run until OpenAI says it is used up, with your OpenAI key connected too: the turn should go on on the key without a break, and the Models page should show the plan `limited` with when it resets. What OpenAI really sends then (the body, any reset time) has only been read from its documentation and Codex's source. | Everything OpenAI was built and tested against a fake OpenAI written from OpenAI's documentation. Whether a plan accepts the exact request Pi sends, and how refreshing behaves over days, has not been seen for real. | Trusting OpenAI models and ChatGPT sign-in |
| 26 | **Anthropic's models in Claude Code** (decision 0032): (a) Anthropic's legal page requires a hosted operator to accept Anthropic's Commercial Terms before running Claude Code, so accepting them is the precondition for offering Anthropic's models on a hosted server (without it: `ANTHROPIC_ALLOWED_MODELS=none` and an OpenAI `NANODE_DEFAULT_MODEL`, deploy.md). Still open: whether keeping a user's `claude setup-token` token sealed on the server counts as "storing" a session token (an open issue asks: github.com/anthropics/claude-code/issues/115817). For a server you run for yourself, it is the GitHub Actions pattern Anthropic documents. (b) Connect your own Anthropic API key in the app if you want a thread to go on when your plan runs out: there is no server key, and Anthropic's terms forbid one for Claude Code anyway. (c) One real run with your plan, which I can do with you: run `claude setup-token`, paste it on the Models page, run a turn on an Anthropic model, and run one until the plan reports a limit. | Built and tested against fakes only: the control plane never sees a real Claude Code, the proxy's Anthropic beta list comes from Claude Code 2.1.346's strings and docs, and nothing has checked what Claude Code prints when a plan runs out or how it resumes on a key. | Trusting Claude Code threads |
