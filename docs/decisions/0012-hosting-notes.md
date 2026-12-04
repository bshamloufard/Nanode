# 0012 Hosting facts that shape the control plane

Date: 2026-12-03. Status: provisional.

From `docs/research/platform.md`:

- **Railway sleeps a service only after about ten minutes with no outbound
  traffic.** A database pool with idle connections, or any connected
  daemon, keeps it awake. The pool uses `min_connections = 0` and a short
  idle timeout so an idle account really is idle. The first request after
  sleep can fail, so cron calls are idempotent and the next tick repairs a
  missed one.
- **Railway ends an HTTP request after 15 minutes.** WebSockets are exempt.
  A single streamed model call longer than that would be cut; the harness
  retries it. Render is the fallback host if this bites.
- **Railway's JSON config file stops being read on 2027-01-01.** Deployment
  uses a Dockerfile and documents the few service settings instead of
  depending on a config-as-code format in flux.
- **Supabase's direct Postgres address is IPv6 only.** `DATABASE_URL` uses
  the session pooler (port 5432), not transaction mode, which breaks
  prepared statements.
- **The control plane's database role bypasses row-level security.** RLS
  protects direct client reads; every control-plane query filters by user
  itself, and tests check both.
- **APNs** is called with plain HTTP/2 and a signed token, not the `a2`
  crate, which is stale and cannot be pointed at a fake.
- **GitHub installation tokens** are long now (about 520 characters) and are
  never stored.
