# 0012 Hosting facts that shape the control plane

Date: 2026-12-03. Status: provisional.

From `docs/research/platform.md`, with the Railway and Supabase facts
checked again against their documentation on 2026-12-04:

- **Railway sleeps a service after 5 to 10 minutes with no outbound
  traffic** (Railway's "Serverless" page: inactivity is sampled after 5
  minutes), when sleep is on for the service; services on Railway's Free
  plan always sleep. A database pool with idle connections, or any connected
  daemon, keeps it awake. The pool uses `min_connections = 0` and a short
  idle timeout so an idle account really is idle. The first request after
  sleep can fail, so cron calls are idempotent and the next tick repairs a
  missed one.
- **Railway ends an HTTP request after 15 minutes, and two limits are
  five minutes** (Railway's "Specs and limits" page): a request with no
  data flowing for 5 minutes is cut, and a request body must finish
  uploading within 5 minutes. WebSockets are exempt and may stay open
  indefinitely. A single streamed model call longer than 15 minutes, or
  silent for 5, would be cut; the harness retries it. Capsules and videos
  go to storage by presigned URL, not through the control plane, so the
  upload limit should touch only the smaller bodies that do pass through
  it (inferred from the code, not measured). Render is the fallback host
  if this bites.
- **Railway's JSON config file stops being read on 2027-01-01.** Deployment
  uses a Dockerfile and documents the few service settings instead of
  depending on a config-as-code format in flux; Railway's API
  (`serviceInstanceUpdate`) sets them too (`dockerfilePath`,
  `healthcheckPath`). The Dockerfile has no cache mount, because Railway
  accepts one only with the service's id written into it (Railway's
  "Dockerfiles" page).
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
