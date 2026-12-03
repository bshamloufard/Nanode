# Needed from the owner

What the build needs from you, why, and what it blocks. Nothing here stops
the work: everything is built and tested against fakes until the real thing
arrives. Give secrets as environment variables at the end, never in the
repository.

| # | What | Why | Blocks |
|---|---|---|---|
| 1 | **A Daytona account and API key** (`DAYTONA_API_KEY`, and the organisation id if the key spans several), with a spend cap you are comfortable with | The provider check has only run against a fake Daytona that I wrote from Daytona's documentation. The fake encodes 34 guesses about how the real service behaves (listed in [docs/reports/phase-0.md](docs/reports/phase-0.md)); one run of `nanode-provider-check --provider daytona` against a real account confirms or corrects them in a few minutes and costs cents. | Trusting the sandbox layer; real pause and resume timings |
| 2 | **A decision on the Daytona tier.** Tier 1 and 2 sandboxes can only reach a fixed list of hosts, which includes `*.railway.app`, `*.supabase.co` and `*.anthropic.com`. A custom domain for the control plane needs Tier 3 (a $500 top-up). Tier 1 also caps the account at 10 vCPU in total, which is five 2-vCPU sandboxes at once. | The daemon dials out from the sandbox to the control plane. On Tier 1 or 2 the control plane must stay on its `*.railway.app` address. The ten-thread exit test of phase 4 needs more than Tier 1's pool, or 1-vCPU sandboxes. | A custom domain; ten real threads in parallel |
| 3 | **A VM snapshot in the Daytona account** built from Nanode's image (I will give the exact steps once the image exists in phase 1; a Daytona VM snapshot cannot be built from a Dockerfile, it is made from a registry image or by snapshotting a prepared sandbox) | Daytona decides VM or container, and the machine's size, from the snapshot. The adapter refuses to start on a snapshot that is not of class `linux-vm`. | Any real sandbox |
| 4 | **An Anthropic API key** (`ANTHROPIC_API_KEY`) | The model proxy adds it to the agent's calls. Before anything else it is used for one check: that the requests the Pi harness sends are accepted by `claude-opus-5-5` (decision 0010; so far only verified against a fake model server). | Any real agent run |
