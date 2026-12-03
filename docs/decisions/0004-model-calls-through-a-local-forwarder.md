# 0004 Model calls go through a forwarder in the daemon

Date: 2026-12-03. Status: provisional.

Fixed point from the plan: model keys never enter a sandbox, and the harness
calls the proxy with a short-lived token scoped to one thread.

A short-lived token in the harness's configuration file would have to be
rewritten while the harness runs, and long turns outlive a token. Instead
the harness is pointed at `http://127.0.0.1:<port>` inside the VM, served by
the daemon. The daemon adds the current proxy token and forwards the request
to the control plane's proxy, which checks the token and the budget, adds
the real key, and streams the answer back while metering usage.

The control plane refreshes the proxy token over the daemon's socket before
it expires. The harness's configuration holds only a dummy key and never
changes.

Three token kinds, all signed by the control plane and bound to one thread
and one sandbox generation: boot (single use, 15 minutes), session (daemon
socket, 24 hours, renewed), proxy (model calls, 1 hour, refreshed). A
fourth kind, the git token for the control plane's git proxy, was added
later (decision 0013, item 15).
