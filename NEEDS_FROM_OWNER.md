# Needs from the owner

Everything the build needs from the owner, and why. Nothing here blocks the
build: every item has a fake that the tests run against until the real value
arrives. Secrets are never committed; they go in the environment (see
`.env.example`).

| # | What | Why | Blocks |
|---|------|-----|--------|
| 1 | **Daytona account and API key** (`DAYTONA_API_KEY`, organisation id), with a spend cap set | The sandbox provider. The phase 0 provider check (create, pause, resume, desktop on the VM class) has only run against a fake of Daytona's API. | Real sandboxes; measuring wake times |
| 2 | **Daytona tier decision** | On Daytona tiers 1 and 2 a sandbox may only reach a fixed list of hosts. The list includes `*.railway.app` and `*.supabase.co`, so a control plane on Railway's default domain should work; a custom domain needs tier 3 (a $500 top-up). Tier 1 also caps the account at 10 vCPU, which is five 2-vCPU threads, so the ten-thread test of phase 4 needs tier 2 (card plus $25) or 1-vCPU sandboxes. | Real sandboxes dialling the control plane; ten real threads at once |
| 3 | **Anthropic API key** (`ANTHROPIC_API_KEY`) | The model proxy adds it to the agent's model calls. Until it arrives the agent talks to a scripted fake model. First thing to verify with it: that Pi's requests for `claude-opus-5-5` are accepted (thinking parameters, see decision 0010). | Any real agent work |
