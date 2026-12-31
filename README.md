<h1 align="center">Nanode</h1>

<p align="center">
  <b>A cloud coding agent you run from your phone.</b>
</p>

<p align="center">
  <a href="https://github.com/bshamloufard/nanode/raw/main/docs/demo/nanode-demo.mp4"><picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/demo/nanode-demo-dark.webp">
    <img src="docs/demo/nanode-demo-light.webp" width="100%" alt="The demo: a task typed on an iPhone, the agent's machine live on the screen, taking control of it, the video it sends back, the pull request, and a failed CI run it fixes">
  </picture></a>
</p>

<p align="center">
  <sub><a href="https://github.com/bshamloufard/nanode/raw/main/docs/demo/nanode-demo.mp4">Download it in 4K, with sound</a> · Filmed in the iOS Simulator with a scripted model and a stand-in for GitHub: <a href="docs/demo/script.md">what is real in it</a></sub>
</p>

Give Nanode a task from your iPhone. It starts an agent on its own cloud
machine, with a real desktop and browser. You can watch it work, step in
when you need to, and get back a pull request and a video of the change.

## What it does

- **One machine per thread.** Each task gets its own cloud computer, so agents never step on each other.
- **Watch or take over.** See the agent's screen live, or open a terminal on its machine.
- **Shows its work.** Pull requests on GitHub, plus screen recordings of what changed.
- **Sleeps when idle.** A quiet thread pauses to save money. A message or a failing CI run wakes it.
- **Your keys stay out.** Model API keys and GitHub tokens never enter the agent's machine. A Claude plan you connect is the exception: its token goes to Claude Code on your own threads' machines ([Security](docs/security.md)).

## How it works

```text
  iPhone app ──►  control plane  ──►  one cloud machine per thread
                  (Rust, Railway)      (Daytona: desktop, browser, agent)
                        │
                        └──►  Anthropic · GitHub · Supabase
```

## Try it

Runs on one Linux machine with every outside service faked. No account or key is needed.

```sh
git clone https://github.com/bshamloufard/nanode && cd nanode
scripts/setup.sh
```

On a Mac, use `scripts/mac-dev-up.sh` instead. The full walkthrough is in
**[Getting started](docs/getting-started.md)**.

## Status

> **Early.** Since December 2026 the backend has run on real accounts, and the
> iOS app has been installed on a phone. Most features have still only been
> tested against fakes. See [NEEDS_FROM_OWNER.md](NEEDS_FROM_OWNER.md) for
> what is left.

## Learn more

| | |
|---|---|
| [Getting started](docs/getting-started.md) | Run it locally, try the five demos, build the iOS app |
| [Deploy](docs/deploy.md) | Run it on your own accounts and keys |
| [Security](docs/security.md) | What the code enforces, and what it trusts the model with |
| [Architecture](docs/architecture.md) | How the pieces fit together |

## License

[MIT](LICENSE)
