# Needs from the owner

Everything the build needs from the owner, and why. Nothing here blocks the
build: every item has a fake that the tests run against until the real value
arrives. Secrets are never committed; they go in the environment (see
`.env.example`).

| # | What | Why | Blocks |
|---|------|-----|--------|
