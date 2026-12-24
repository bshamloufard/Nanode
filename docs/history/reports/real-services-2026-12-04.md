# The first run on real services, 2026-12-04

Until this day everything had passed against fakes only. This is what
happened when the backend ran on the owner's real accounts: Supabase
(sign-in, Postgres, Storage), Railway (the control plane), Daytona
(container sandboxes, decision 0021) and Anthropic (the model), with the
command-line client standing in for the phone. Each thing below was done
once, by hand, by the orchestrator; it is a record, not a test that
repeats.

## What ran

| Step | Result |
|---|---|
| The service starts on Railway from `main` | Yes. Its start-up check reported the database, sign-in, model, sandbox, storage and secrets settings as ok, verified the Daytona snapshot against the real account, and `/healthz` answers on the public address |
| Sign-in with `nanode login` | Yes, for a user made with Supabase's admin API (new sign-ups are off) |
| A thread with a plain answer | Yes, after one fix (below). 14 s from the message to a running machine and the daemon's hello; the model's answer came back through the model proxy |
| A turn that uses tools | Yes. The agent wrote a file and ran commands; `id` shows it runs as `agent` (uid 1001), not root. `nanode files` read the workspace back |
| A turn that uses the browser | Yes. The desktop started, the browser opened a GitHub page in 6 s and a screenshot was taken. The page came up unstyled: this Daytona tier lets a sandbox reach github.com but not the host GitHub serves its styles from |
| A screen recording | Yes, later the same day on the snapshot made from `main` after the reliability fixes (`nanode-ctr-39f12dc384c6`): one turn ran a shell command, recorded the screen while the browser opened a page, and published a 14 s video as a stored artifact, which `nanode artifacts` lists. The whole turn took 38 s from a new thread. **Downloading the video was not checked**: the signed address is on Supabase's storage host, which the machine this was run from may not reach |
| Capsules | Written to Supabase Storage after each turn (6 KB to 38 KB) |
| An idle thread | After ten minutes its container was stopped and the thread became `warm` |
| Waking a stopped thread | Yes. A new message started the container and the daemon again; the file written earlier was there and the turn completed |
| More threads than machines | The third thread waited with a plain notice ("running as many sandboxes as it allows") and started when an idle one was stopped. See "Limits" for the fourth |
| Deleting threads | Yes. Their machines were gone from Daytona within a minute |
| Usage | `nanode usage` reported the tokens, the model calls and the sandbox seconds of each thread |

The whole of it cost 9 model calls (about 13 cents) and an hour of
sandbox time (about 12 cents), by the service's own count.

## What it found

1. **The daemon could not start in a container.** The first thread
   failed with `mkdir /run/nanode: permission denied`: the adapter
   delivered the boot file with Daytona's file calls and assumed they act
   as root, and in a container they act as the sandbox's user. No fake
   had modelled that. Fixed (the boot file is staged where only that user
   can enter and installed by root), the fake now models the toolbox's
   user, and a test drives the real adapter against a real account
   (`crates/nanode-sandbox/tests/daytona_real.rs`, ignored by default).
2. **`nanode run` waited for ever when the thread failed before its turn
   started.** Fixed: it ends with status 2 and says why.
3. **The client's live socket takes no proxy.** `nanode` reaches the
   service's REST calls through an HTTPS proxy but not its WebSocket. It
   was run through a small local bridge here. Not fixed; it matters only
   to someone behind such a proxy.
4. **Railway accepts no Dockerfile mounts but cache mounts**, and deploys
   on a push only once it has access to the repository. Both dealt with.

## Limits of the owner's Daytona tier, as met

The account allows 10 vCPU, 10 GiB of memory and 30 GiB of disk for
container sandboxes. A Nanode machine is 2 vCPU, 4 GiB and 8 GiB of disk.

- **Two machines run at once** (memory). `NANODE_MAX_SANDBOXES=2` makes
  the service wait rather than ask for a third.
- **Three machines exist at once, running or stopped** (disk: a stopped
  container still holds its 8 GiB). A warm thread keeps its stopped
  machine for three days by default. So after three threads, **a fourth
  waits until one of the three is deleted or goes cold**: the service
  asked Daytona again every little while, was refused each time, and
  gives up after an hour. When an idle thread was deleted, the fourth
  started within two minutes. The service does not yet make room by
  itself (by saving the oldest warm thread's capsule and destroying its
  machine); that would be a change to the lifecycle and is not made.
- **A sandbox reaches only some hosts** (GitHub, npm, PyPI and the
  service were seen to answer; example.com and wikipedia.org were not).

## What has still not run on real services

- The GitHub App: cloning and pushing through the git proxy, pull
  requests, CI webhooks (no App is registered yet).
- Downloading a stored artifact by its signed address; the live view of
  the desktop, and the user taking control of it.
- A terminal from the client (`nanode term`), approvals, secrets given to
  the agent, connectors.
- A thread going cold and being restored from its capsule on a new
  machine; an archived container started again.
- Account deletion; the cron routes (no `CRON_SHARED_SECRET` is set).
- Push notifications and everything of the iOS track.
- Anything under load or with more than one user.
