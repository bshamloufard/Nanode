# Platform research: control-plane integrations

Researched 2026-12-03 from current primary docs. Each item is marked **confirmed** (read in current primary docs or source code) or **unconfirmed** (inferred, conflicting, or from a secondary source). Placeholders: `<ref>` is the Supabase project ref; `<o>/<r>` is a GitHub owner and repo.

---

## 1. Supabase: JWT verification, API keys, Postgres connection

### 1.1 Signing systems — **confirmed**
- Legacy: one shared JWT secret, HS256. The legacy `anon` and `service_role` keys are JWTs signed with this secret.
- Signing keys (current system): ES256 (P-256, recommended), RS256, or HS256 (shared secret, "not recommended"). EdDSA is listed as "coming soon".
- From 2025-10-01, new projects get asymmetric keys by default. On the same date, existing projects' legacy secret was imported into the signing-keys system as the in-use key.
- Which algorithm new projects default to (ES256 or RS256) is **unconfirmed**: an older changelog says RSA, while the docs recommend ES256. **Accept both ES256 and RS256; select the key by `kid`.**
- Sources: https://supabase.com/docs/guides/auth/signing-keys , https://supabase.com/blog/jwt-signing-keys

### 1.2 JWKS — **confirmed**
```http
GET https://<ref>.supabase.co/auth/v1/.well-known/jwks.json
200 {"keys":[{"kid":"…","alg":"ES256","kty":"EC","crv":"P-256","x":"…","y":"…","key_ops":["verify"],"use":"sig"}]}
```
- `iss` = `https://<ref>.supabase.co/auth/v1`. The JWKS URL is `iss` + `/.well-known/jwks.json`.
- A project that uses only HS256 gets an empty key set. Such tokens cannot be verified locally without the secret; the docs' alternative is to call `GET /auth/v1/user` (see 2.4) and treat 200 as valid.
- Caching: Supabase's edge caches the JWKS for 10 minutes and client libraries cache it for another 10. After creating a standby key or revoking a key, wait at least 20 minutes. If you cache for longer, you need a way to purge.
- Trust every key that is not revoked: in use, standby, and previously used.
- **Design:** cache the JWKS in memory for 10 minutes or less. On an unknown `kid`, refetch at most once per minute, then reject.
- Key lifecycle: standby → in use → previously used → revoked. Each transition is rate-limited to about once per 5 minutes.
- Storage signed URLs use a separate key, so rotating Auth keys does not invalidate them.
- Sources: https://supabase.com/docs/guides/auth/jwts , https://supabase.com/docs/guides/auth/signing-keys

### 1.3 Claims — **confirmed**
Source: https://supabase.com/docs/guides/auth/jwt-fields
```json
{
  "iss": "https://<ref>.supabase.co/auth/v1",
  "aud": "authenticated",             // string OR array
  "exp": 0, "iat": 0,
  "sub": "uuid",                      // user id
  "role": "authenticated",            // authenticated | anon | service_role
  "aal": "aal1",                      // aal1 | aal2
  "session_id": "uuid",
  "email": "…", "phone": "…",
  "is_anonymous": false,
  "amr": [{"method":"oauth","timestamp":0}],   // optional
  "app_metadata": {}, "user_metadata": {},     // optional
  "jti": "…", "nbf": 0                         // optional
}
```
- `ref` appears only in `anon` and `service_role` tokens. `ref` is a Rust keyword, so name the field with `#[serde(rename = "ref")]`.
- Verification checks:
  - `alg` must be on an allowlist, never taken from the token.
  - `iss` must match exactly.
  - `aud` must contain `authenticated`.
  - `exp` and `nbf` must hold, with ±30 s leeway.
  - Reject `is_anonymous == true` unless anonymous use is allowed.
- Never authorize on `user_metadata`; users can edit it.
- The access-token lifetime is set per project; the token response returns it as `expires_in`. A features page says the default for signing keys is 5 minutes — **unconfirmed** (https://supabase.com/features/jwt-signing-keys). Do not hard-code a lifetime.

### 1.4 API keys — **confirmed**
Source: https://supabase.com/docs/guides/api/api-keys
| Key | Prefix | Postgres role | Use |
|---|---|---|---|
| Publishable | `sb_publishable_…` | `anon`, or `authenticated` when a user JWT is also sent | iOS app |
| Secret | `sb_secret_…` | `service_role` (BYPASSRLS) | control plane only |

- Send the key in the `apikey` header; WebSockets take it as a query parameter instead. The gateway swaps the key for a short-lived JWT.
- A secret key is rejected with 401 when the `User-Agent` looks like a browser. Give reqwest a non-browser UA.
- A secret key bypasses RLS only when the request carries no user `Authorization` token. With a user token, that user's RLS applies.
- The legacy `anon` and `service_role` JWT keys are deprecated. The removal date is **unconfirmed**: one docs page says "early 2027", another "by the end of 2026", and the blog "late 2026, TBC". Projects restored after 2025-11-01 have no legacy keys. **Do not use legacy keys.**

### 1.5 Postgres connection — **confirmed** (sqlx-specific notes **unconfirmed**)
Source: https://supabase.com/docs/guides/database/connecting-to-postgres
| Mode | URL | Notes |
|---|---|---|
| Direct | `postgresql://postgres:[PW]@db.<ref>.supabase.co:5432/postgres` | **IPv6 only**, unless the paid IPv4 add-on (Pro+) is enabled |
| Supavisor session | `postgresql://postgres.<ref>:[PW]@aws-[N]-[region].pooler.supabase.com:5432/postgres` | IPv4; recommended for persistent backends on IPv4-only networks |
| Supavisor transaction | same host, port `6543` | no prepared statements, pipelining, SET, advisory locks, LISTEN/NOTIFY or temp tables |
| Dedicated PgBouncer (Pro+) | `db.<ref>.supabase.co:6543` | transaction mode; prepared statements need PgBouncer 1.21+ |

- The pooler hostname cannot be derived from the region. Copy it from the dashboard's Connect dialog.
- TLS: use `sslmode=require`, or `verify-full` with the Supabase root CA.
- **For sqlx (unconfirmed):** sqlx caches prepared statements, so avoid transaction mode on port 6543. Two options:
  - (a) Direct connection, with Railway outbound IPv6 enabled (§9).
  - (b) Supavisor session mode on 5432.
- `LISTEN/NOTIFY` works only with direct or session mode.
- The `postgres` user owns the tables and therefore bypasses RLS (owners bypass unless `FORCE ROW LEVEL SECURITY` is set). See §5. Source: https://supabase.com/docs/guides/database/postgres/roles

---

## 2. Sign in with Apple and headless sessions

### 2.1 Native Apple sign-in (iOS → Supabase) — **confirmed**
```http
POST https://<ref>.supabase.co/auth/v1/token?grant_type=id_token
apikey: sb_publishable_…
Content-Type: application/json

{"provider":"apple","id_token":"<Apple identityToken>","nonce":"<RAW nonce>"}
```
- The body may also carry `access_token`, `client_id`, `issuer` and `link_identity`.
- Nonce: the app sets `ASAuthorizationAppleIDRequest.nonce = sha256hex(raw)` and sends **raw**. Supabase checks `hex(sha256(raw)) == id_token.nonce`. The nonce must be present in both or absent in both, otherwise the request fails.
- Audience: the id_token `aud` (the bundle ID) must be in the Apple provider's "Client IDs" list.
  - A native-only app needs no Services ID and no OAuth secret, so there is no 6-month `.p8` client-secret rotation.
  - If a web Services ID is also used, it must come first in the list.
- Apple sends the user's full name only on the first authorization. The app must save it itself with `updateUser` / `PUT /auth/v1/user`.
- Sources: https://supabase.com/docs/guides/auth/social-login/auth-apple , https://github.com/supabase/auth/blob/master/internal/api/token_oidc.go , https://github.com/supabase/auth/blob/master/openapi.yaml

### 2.2 Token response (all grants) — **confirmed**
```json
{"access_token":"<jwt>","token_type":"bearer","expires_in":3600,"expires_at":1764800000,
 "refresh_token":"<opaque>","user":{…},"weak_password":null}
```

### 2.3 Headless sessions (tests, CLI, daemon dev) — **confirmed**
```http
POST /auth/v1/token?grant_type=password        {"email":"…","password":"…"}
POST /auth/v1/token?grant_type=refresh_token   {"refresh_token":"…"}      # refresh tokens are single-use; store the new one
POST /auth/v1/token?grant_type=pkce            {"auth_code":"…","code_verifier":"…"}
POST /auth/v1/logout?scope=global|local|others  Authorization: Bearer <jwt>
```
- Create a test user (admin; uses the secret key):
```http
POST /auth/v1/admin/users
apikey: sb_secret_…
Authorization: Bearer sb_secret_…     # whether this header is needed alongside apikey is unconfirmed; supabase-js sends both
{"email":"ci@example.test","password":"…","email_confirm":true,"user_metadata":{},"app_metadata":{}}

POST /auth/v1/admin/generate_link     {"type":"magiclink","email":"…"}
→ {"action_link","email_otp","hashed_token","verification_type",…}
```
- The routes come from the Go router: https://github.com/supabase/auth/blob/master/internal/api/api.go

### 2.4 Validate a token remotely — **confirmed**
```http
GET /auth/v1/user
apikey: sb_publishable_…
Authorization: Bearer <user jwt>
→ 200 user | 401/403
```

---

## 3. Supabase Storage over S3

### 3.1 Endpoint and auth — **confirmed**
Source: https://supabase.com/docs/guides/storage/s3/authentication
- Endpoint: `https://<ref>.storage.supabase.co/storage/v1/s3`. The direct storage host is preferred over `<ref>.supabase.co/storage/v1/s3` for large uploads.
- Region: the project region shown on the S3 settings page. Local dev uses region `local` and `http://127.0.0.1:54321/storage/v1/s3`.
- Path-style addressing is required (`force_path_style(true)`).
- S3 access keys are generated in Storage → S3 settings. They are server-only, give full access and **bypass RLS**.
- Session-token mode applies RLS as the user: access_key_id = `<ref>`, secret = the anon key, session_token = the user's JWT. The publishable key is not yet supported here.

### 3.2 Compatibility — **confirmed**
Source: https://supabase.com/docs/guides/storage/s3/compatibility
- Supported operations:
  - Objects: HeadObject, GetObject (with Range), PutObject, DeleteObject(s), CopyObject, ListObjects / ListObjectsV2.
  - Multipart: Create, UploadPart, UploadPartCopy, Complete, Abort, ListParts, ListMultipartUploads.
  - Presigned URLs (SigV4 query parameters).
- Not supported: Content-MD5, SSE, ACLs, tagging, bucket CORS, checksum headers, versioning.
- Incomplete multipart uploads are aborted after 24 hours.
- Size limits:
  - Free plan: global 50 MB per object; default bucket limit 52428800 bytes.
  - Pro/Team: up to 500 GB. A KB article gives conflicting figures (standard 5 GB, resumable/S3 50 GB), so the true ceiling is **unconfirmed**.
  - Over the limit returns `413 EntityTooLarge`.
  - Source: https://supabase.com/docs/guides/storage/uploads/file-limits
- Third-party test, **unconfirmed** by Supabase (https://erfi.dev/reference/supabase-storage-large-objects/, 2026-10-21):
  - Wrong `x-amz-checksum-*` and Content-MD5 values are accepted and stored silently, so **compute and store our own sha256**.
  - Multi-range requests return the whole object.
  - A part's ETag is the MD5 of that part.

### 3.3 Rust clients — **confirmed** (versions from crates.io)
- `aws-sdk-s3` 1.163.0:
  - Set `force_path_style(true)`.
  - The endpoint **must end with a slash**, `…/storage/v1/s3/`, or the path prefix is dropped (open bug https://github.com/awslabs/aws-sdk-rust/issues/1387).
  - Optionally set `request_checksum_calculation(WhenRequired)`; AWS SDKs have sent CRC32 by default since early 2025, and Supabase tolerates it.
- `object_store` 0.14.2: path style is the default. Endpoint with a path prefix plus `/bucket` works.
```rust
let conf = aws_sdk_s3::config::Builder::new()
    .endpoint_url(format!("{}/", s3_endpoint.trim_end_matches('/')))
    .region(Region::new(s3_region)).force_path_style(true)
    .credentials_provider(Credentials::new(ak, sk, None, None, "env")).build();
// presigned GET for video playback:
client.get_object().bucket(b).key(k).presigned(PresigningConfig::expires_in(Duration::from_secs(300))?).await?
```

### 3.4 Native signed URLs (non-S3 alternative) — **confirmed** from supabase/storage source
```http
POST /storage/v1/object/sign/{bucket}/{path}          {"expiresIn":300}
→ {"signedURL":"/object/sign/{bucket}/{path}?token=…"}
GET  /storage/v1/object/sign/{bucket}/{path}?token=…   (supports Range)

POST /storage/v1/object/upload/sign/{bucket}/{path}   x-upsert: true
→ {"url":"/object/upload/sign/…?token=…","token":"…"}
PUT  /storage/v1/object/upload/sign/{bucket}/{path}?token=…
```
- RLS is checked once, when the URL is signed; after that the URL bypasses it.
- The upload URL lifetime is fixed and not configurable, believed to be 2 hours — **unconfirmed**.

---

## 4. Supabase Cron → control plane — **confirmed**
Sources: https://supabase.com/docs/guides/cron/quickstart , https://supabase.com/docs/guides/database/extensions/pg_net , https://supabase.com/docs/guides/functions/schedule-functions

Nanode's own schedule is `scripts/install-cron.sh` (SQL in `scripts/cron/`), built on the pattern below and checked again on 2026-12-03: it calls `/internal/cron/tick` every minute and `/internal/cron/sweep` hourly (the `/reap` path below was a placeholder).
```sql
-- secrets in Vault, not in job text
select vault.create_secret('https://nanode-api.example/internal/cron', 'cp_url');
select vault.create_secret('<random 32+ bytes>', 'cp_cron_secret');

select cron.schedule('reaper', '* * * * *', $$
  select net.http_post(
    url := (select decrypted_secret from vault.decrypted_secrets where name='cp_url') || '/reap',
    headers := jsonb_build_object(
      'Content-Type','application/json',
      'Authorization','Bearer ' || (select decrypted_secret from vault.decrypted_secrets where name='cp_cron_secret')),
    body := jsonb_build_object('at', now()),
    timeout_milliseconds := 30000);
$$);
-- same name again = upsert. Sub-minute: '30 seconds' ('[1-59] seconds', Postgres ≥ 15.1.1.61)
select cron.unschedule('reaper');  -- cron.alter_job(job_id, schedule := …, active := false) also exists

-- observability
select * from cron.job_run_details order by start_time desc limit 20;  -- never auto-purged: schedule a cleanup
select id, status_code, timed_out, error_msg, created from net._http_response
 where status_code >= 400 or error_msg is not null;                    -- kept 6 h
```
- `net.http_post(url, body jsonb, params jsonb, headers jsonb, timeout_milliseconds int default 2000)` returns a request id.
  - It is asynchronous: the request is sent only after the transaction commits, and responses go to `net._http_response`.
  - Throughput is about 200 req/s. Only GET, POST and DELETE are available; POST bodies are JSON.
- pg_cron does not retry and pg_net does not either. **The control plane must make cron endpoints idempotent**, and every run must catch up on whatever previous runs missed. A cold Railway instance can 502 on its first request (§9), so raise the 2 s default timeout to 30 s. A missed tick is fine because the next one catches up.

---

## 5. Row Level Security — **confirmed** unless marked
Sources: https://supabase.com/docs/guides/database/postgres/row-level-security , https://supabase.com/docs/guides/storage/security/access-control
```sql
alter table public.threads enable row level security;
revoke all on table public.threads from anon, authenticated;     -- new public tables GRANT ALL to anon/authenticated/service_role
grant select, insert, update, delete on table public.threads to authenticated;

create policy threads_select on public.threads for select to authenticated
  using ((select auth.uid()) = user_id);
create policy threads_insert on public.threads for insert to authenticated
  with check ((select auth.uid()) = user_id);
create policy threads_update on public.threads for update to authenticated
  using ((select auth.uid()) = user_id) with check ((select auth.uid()) = user_id);
create policy threads_delete on public.threads for delete to authenticated
  using ((select auth.uid()) = user_id);
create index threads_user_id_idx on public.threads (user_id);    -- every policy filter column, leading btree column
```
- Wrapping a call in `(select auth.uid())` turns it into an initPlan, evaluated once per statement instead of once per row. This works for `auth.uid()`, `auth.jwt()` and security-definer functions.
- Always write `to authenticated`; a policy without a `to` clause also applies to `anon`.
- Grants decide which operations a role may attempt at all; policies decide which rows. A missing grant returns `42501`.
- Views bypass RLS by default (security definer) unless created with `security_invoker = true`.
- An upsert needs INSERT, SELECT and UPDATE policies.
- A `security definer` function owned by `postgres` bypasses RLS. Set `search_path = ''` and put such functions in a non-exposed `private` schema.
- Storage paths scoped to the owner:
```sql
create policy "own video read" on storage.objects for select to authenticated
  using (bucket_id = 'videos' and (storage.foldername(name))[1] = (select auth.jwt()->>'sub'));
```
- **The control plane connects as `postgres` (or `service_role`) and so bypasses RLS.** RLS therefore protects only clients that call PostgREST or Storage directly (the iOS app, if it does).
- Option for checking user-scoped queries in the service (**unconfirmed** for production use; the docs show it only in pgTAP tests), run inside a transaction:
```sql
set local role authenticated;
select set_config('request.jwt.claims', '{"sub":"<uuid>","role":"authenticated"}', true);
```
- Tests: pgTAP in `supabase/tests/<table>_rls_test.sql`, using `set local role authenticated; set local request.jwt.claim.sub = '…'`.

---

## 6. APNs — **confirmed**
Sources: https://developer.apple.com/documentation/usernotifications/sending-notification-requests-to-apns , https://developer.apple.com/documentation/usernotifications/establishing-a-token-based-connection-to-apns , https://developer.apple.com/documentation/usernotifications/handling-notification-responses-from-apns , https://developer.apple.com/documentation/usernotifications/pushing-background-updates-to-your-app

### 6.1 Connection
- HTTP/2 over TLS 1.2+, to `api.sandbox.push.apple.com:443` (development) or `api.push.apple.com:443` (production). Port 2197 is an alternative.
- Reuse one connection. Until the first valid provider token is accepted, only one concurrent stream is allowed.
- Do a fresh DNS lookup for each new connection. Send an HTTP/2 PING if the connection has been idle for an hour or more.

### 6.2 Provider token (JWT)
```
header: {"alg":"ES256","kid":"<10-char Key ID>"}
claims: {"iss":"<10-char Team ID>","iat":<epoch s>}
signed with the .p8 (PKCS#8 P-256) key
```
- Regenerate the token every 20–60 minutes; cache it and share it across requests. A token older than 60 minutes gets `403 ExpiredProviderToken`. Refreshing more often than every 20 minutes gets `429 TooManyProviderTokenUpdates`.
- A key can be team-scoped, environment-specific (at most two per environment), or topic-specific. A key for the wrong environment gets `403 BadEnvironmentKeyIdInToken`.

### 6.3 Request
```http
POST /3/device/<hex device token>
authorization: bearer <provider jwt>
apns-topic: <bundle id>                     # required with token auth
apns-push-type: alert | background | …     # required
apns-priority: 10 | 5 | 1                   # background MUST be 5
apns-expiration: <epoch s>                  # 0 = deliver once, no store
apns-collapse-id: <≤64 bytes>               # optional
apns-id: <uuid>                             # optional; echoed back

{"aps":{"alert":{"title":"Thread needs you","body":"…"},"sound":"default","thread-id":"<thread>"},"thread":"<id>"}
{"aps":{"content-available":1},"thread":"<id>"}   # background: priority 5, ≤2–3/hour (throttled)
```
- The payload is at most 4096 bytes, uncompressed.

### 6.4 Response
- `200`: empty body, with an `apns-id` header.
- Errors return a JSON body `{"reason":"…","timestamp":<ms>?}`:

| Status | Reasons | Action |
|---|---|---|
| 400 | `BadDeviceToken` (also a sandbox/production mismatch), `DeviceTokenNotForTopic`, `BadTopic`, `MissingTopic`, `InvalidPushType`, `BadCollapseId`, `BadPriority`, `PayloadEmpty` | fix the request; for BadDeviceToken, check the environment |
| 403 | `ExpiredProviderToken`, `InvalidProviderToken`, `MissingProviderToken`, `BadEnvironmentKeyIdInToken`, `UnrelatedKeyIdInToken` | regenerate the JWT or fix the key |
| 410 | `Unregistered`, `ExpiredToken` (with `timestamp`) | **delete the device token** |
| 413 | `PayloadTooLarge` | — |
| 429 | `TooManyRequests`, `TooManyProviderTokenUpdates` | back off |
| 500 / 503 | `InternalServerError`, `ServiceUnavailable`, `Shutdown` | retry with backoff, or reconnect |

### 6.5 Rust — **confirmed** (crates.io)
- `a2` 0.10.0 was last released in 2024-05. Its endpoint is a fixed enum (Production or Sandbox, the latter `api.development.push.apple.com`), so **it cannot point at a fake**.
- **Use reqwest (http2) with jsonwebtoken (ES256)** and an `APNS_BASE_URL` setting instead. For the local fake, use h2c with `http2_prior_knowledge()`.

---

## 7. GitHub App

### 7.1 App JWT — **confirmed**
Source: https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-a-json-web-token-jwt-for-a-github-app
```
RS256; claims {"iat": now-60, "exp": now+540 (≤ 600), "iss": "<client ID (recommended) or app ID>"}
Authorization: Bearer <jwt>
Accept: application/vnd.github+json
X-GitHub-Api-Version: 2026-03-10
```
- The current API version is `2026-03-10`. A request without the header defaults to `2022-11-28`, which is supported until 2028-03-10. Pin the version explicitly. Source: https://docs.github.com/en/rest/about-the-rest-api/api-versions

### 7.2 Installation token, scoped to one repo — **confirmed**
Source: https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-an-installation-access-token-for-a-github-app
```http
GET  /repos/{o}/{r}/installation                → {"id":123,…}    (also /orgs/{org}/installation, /users/{u}/installation, /app/installations)
POST /app/installations/123/access_tokens
{"repositories":["r"],                           # or "repository_ids":[…]; ≤500
 "permissions":{"contents":"write","pull_requests":"write","actions":"read","checks":"read"}}
→ 201 {"token":"ghs_…","expires_at":"…","permissions":{…},"repositories":[…]}
```
- The token lasts 1 hour; an expired token gets 401. The requested permissions must be a subset of what the installation grants.
- **The token format changed:** installation tokens are now stateless, `ghs_<APPID>_<JWT>`. They are about 520 characters, variable in length, and contain dots. The rollout finished 2026-10-02.
  - The `X-GitHub-Stateless-S2S-Token` opt-out header stopped working on 2026-11-30.
  - Treat tokens as opaque; GitHub's recommended pattern is `ghs_[A-Za-z0-9\.\-_]{36,}`.
  - **Store them in `text` columns with no length cap.** Do not log them; any secret scanner must match the new pattern.
  - Sources: https://github.blog/changelog/2026-10-02-stateless-github-app-installation-tokens-rolled-out , https://github.blog/changelog/2026-05-15-github-app-installation-tokens-per-request-override-header

### 7.3 Git over HTTPS (in-VM push) — **confirmed**
```
https://x-access-token:<installation token>@github.com/<o>/<r>.git
```
- Needs `contents: write`.
- Pushing changes under `.github/workflows/` also needs `workflows: write` — **unconfirmed** (that is the classic OAuth scope; the App permission name is "Workflows").

### 7.4 Open a PR — **confirmed**
```http
POST /repos/{o}/{r}/pulls
{"title":"…","head":"nanode/thread-abc","base":"main","body":"…","draft":true,"maintainer_can_modify":true}
→ 201 {"number":…,"html_url":…}
```
- `head_repo` is also accepted.

### 7.5 Permissions to request — **confirmed** unless marked
| Permission | Level | Why |
|---|---|---|
| Metadata | read | always granted |
| Contents | write | push branches |
| Pull requests | write | open and update PRs |
| Checks | read | `check_suite` and `check_run` events |
| Actions | read | `workflow_run` events, jobs, logs |
| Workflows | write | only if the agent edits CI files — **unconfirmed** |

### 7.6 Webhooks — **confirmed**
Sources: https://docs.github.com/en/webhooks/using-webhooks/validating-webhook-deliveries , https://docs.github.com/en/webhooks/webhook-events-and-payloads
```http
POST /webhooks/github
X-GitHub-Event: workflow_run
X-GitHub-Delivery: <guid>                  # idempotency key: store it, ignore repeats
X-GitHub-Hook-ID: …
X-GitHub-Hook-Installation-Target-Type: integration
X-GitHub-Hook-Installation-Target-ID: <app id>
X-Hub-Signature-256: sha256=<hex HMAC-SHA256(webhook_secret, raw body)>
User-Agent: GitHub-Hookshot/…
```
- Verify the HMAC over the **raw bytes** before parsing, and compare in constant time.
- Test vector: secret `It's a Secret to Everybody`, body `Hello, World!` → `757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17`.
- Payloads are at most 25 MB. App deliveries include `installation.id`.
- **"CI failed on branch X"** — recommendation:
  - Primary: subscribe to `workflow_run` (needs Actions: read) and act when `action == "completed"` and `workflow_run.conclusion == "failure"`. Useful fields:
    - `workflow_run.{id, head_branch, head_sha, run_attempt, pull_requests[], html_url}`
    - `repository.full_name`
    - `installation.id`
  - Generic fallback for CI outside GitHub Actions: `check_suite` with action `completed` (needs Checks: read). Its `head_branch` is null and `pull_requests` is empty for fork PRs.
  - `check_run` is finer-grained, one event per check.
  - Match on `(repo, head_branch)` and also check `head_sha` against the commit the agent pushed.

### 7.7 Fetching failure logs — **confirmed**
Source: https://docs.github.com/en/rest/actions/workflow-jobs
```http
GET /repos/{o}/{r}/actions/runs/{run_id}/jobs?filter=latest   → {"jobs":[{"id","conclusion","steps":[{"number","name","conclusion"}]}]}
GET /repos/{o}/{r}/actions/jobs/{job_id}/logs                 → 302 Location: <plain-text URL, expires in 1 min>
```
- Per-step logs: `GET …/actions/jobs/{job_id}/steps/{step_number}/logs`.
- reqwest follows the redirect by default. Do not forward the `Authorization` header to the redirect target; reqwest strips it on cross-host redirects.
- Rust: `octocrab` 0.55.0 exists, but plain reqwest keeps the base URL easy to swap for a fake.

---

## 8. Anthropic API (proxy) — **confirmed**
Sources: https://platform.claude.com/docs/en/api/messages , https://platform.claude.com/docs/en/build-with-claude/streaming , https://platform.claude.com/docs/en/api/errors , https://platform.claude.com/docs/en/api/versioning , https://platform.claude.com/docs/en/api/rate-limits , https://platform.claude.com/docs/en/build-with-claude/token-counting , https://platform.claude.com/docs/en/about-claude/pricing

### 8.1 Request headers
```http
POST https://api.anthropic.com/v1/messages
x-api-key: <real key — injected by proxy, never in the VM>
anthropic-version: 2023-06-01 | 2026-10-21
anthropic-beta: <pass through>
content-type: application/json
```
- `anthropic-version`: the newest is `2026-10-21`, which rejects `temperature`, `top_p` and `top_k` with a 400 on every model and changes some citation and document behaviour. `2023-06-01` remains valid.
- **Pass the client's `anthropic-version` and `anthropic-beta` through unchanged.** If the client sends none, use the default from config.
- Every response carries a `request-id` header. Log it and return it to the client.

### 8.2 SSE stream (`"stream": true`)
```
event: message_start        data: {"type":"message_start","message":{"id","model","content":[],"usage":{…}}}
event: content_block_start  data: {"type":"content_block_start","index":0,"content_block":{…}}
event: ping                 data: {"type":"ping"}                    # anywhere
event: content_block_delta  data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta"|"input_json_delta"|"thinking_delta"|"signature_delta",…}}
event: content_block_stop   data: {"type":"content_block_stop","index":0}
event: message_delta        data: {"type":"message_delta","delta":{"stop_reason","stop_sequence"},"usage":{…}}   # ≥1; usage CUMULATIVE
event: message_stop         data: {"type":"message_stop"}
event: error                data: {"type":"error","error":{"type":"overloaded_error","message":"…"}}   # can arrive after HTTP 200
```
- Some blocks arrive whole in `content_block_start` with no deltas.
- **Metering:**
  - Read `usage` from `message_start`. Overwrite it with each `message_delta.usage`, whose values are cumulative, not increments.
  - `message_delta.usage` has no `cache_creation` TTL breakdown, so keep that from `message_start`.
  - A server-side fallback block can switch the model mid-stream. How that is billed is **unconfirmed**; record the model at each boundary.
- Forward bytes as they arrive (no buffering) and parse a copy for metering. When the client disconnects, cancel the upstream request; tokens already produced are still billed.

### 8.3 Usage object
```json
{"input_tokens":0,"output_tokens":0,
 "cache_creation_input_tokens":0,"cache_read_input_tokens":0,
 "cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":0},
 "output_tokens_details":{"thinking_tokens":0},
 "server_tool_use":{"web_search_requests":0,"web_fetch_requests":0},
 "service_tier":"standard","speed":"standard","inference_geo":"global"}
```
- Total input = `input_tokens` + `cache_creation_input_tokens` + `cache_read_input_tokens`.

### 8.4 Errors
```json
{"type":"error","error":{"type":"rate_limit_error","message":"…","details":{"error_code":"…"}},"request_id":"req_…"}
```
| HTTP | type | Notes |
|---|---|---|
| 400 | invalid_request_error | |
| 401 | authentication_error | |
| 402 | billing_error | |
| 403 | permission_error | |
| 404 | not_found_error | |
| 409 | conflict_error | |
| 413 | request_too_large | 128 MB limit for Messages, returned by Cloudflare (the body may not be JSON) |
| 429 | rate_limit_error | carries `retry-after`; a spend-cap 429 has `error_code: enforced_spend_limit_reached` and no `retry-after` |
| 500 | api_error | |
| 504 | timeout_error | |
| 529 | overloaded_error | |

- Obey the `x-should-retry` and `retry-after` response headers.
- Rate-limit headers: `anthropic-ratelimit-{requests,tokens,input-tokens,output-tokens}-{limit,remaining,reset}`.
- The proxy's own limits (per-thread budget, invalid thread token) should use the same body shape: 429 `rate_limit_error` or 401 `authentication_error`. SDK retry logic then behaves correctly.

### 8.5 Token counting
```http
POST /v1/messages/count_tokens   (same body as /v1/messages, minus stream/max_tokens)
→ {"input_tokens": N}
```
- Free, but rate-limited by requests per minute. The count is an estimate.

### 8.6 Prices (USD per million tokens), read 2026-12-03
| Model | Input | 5m cache write | 1h cache write | Cache read | Output |
|---|---|---|---|---|---|
| Opus 5.5 | 4.00 | 5.00 | 8.00 | 0.20 | 20.00 |
| Sonnet 5.5 | 2.00 | 2.50 | 4.00 | 0.10 | 10.00 |
| Haiku 5.5 (prompt ≤100k) | 0.10 | 0.125 | 0.20 | 0.01 | 0.50 |
| Haiku 5.5 (prompt >100k) | 0.50 | 0.625 | 1.00 | 0.05 | 2.50 |
| Fable 5.2 | 8.00 | 10.00 | 16.00 | 0.20 | 40.00 |

- Cache writes cost 1.25× input (5-minute) or 2× input (1-hour).
- Cache reads cost 0.05× input on Opus, Sonnet and Haiku 5.5, and 0.025× on Fable 5.2.
- Modifiers:
  - Batch: −50%.
  - Fast mode: Opus 5.5 $8 / $40; Fable 5.2 $16 / $80.
  - `inference_geo` US-only: ×1.1.
  - Web search: $10 per 1,000 searches.
- **Keep prices in a config table keyed by model; do not hard-code them.**

---

## 9. Hosting

### 9.1 Railway serverless (sleep) — **confirmed**
Source: https://docs.railway.com/deployments/serverless
- **Railway decides to sleep from outbound traffic only.** A service sleeps after roughly 10 minutes with no outbound packets.
  - Anything that sends packets keeps it awake: DB pool keepalives, telemetry, NTP, private-network traffic, and responses to inbound requests.
  - An inbound request from the internet or the private network wakes it. Expect a cold boot, and the **first request may get a 502**.
- A change to the serverless setting takes effect only on the next deploy.
- **Implications for Nanode:**
  - The sqlx pool needs `min_connections(0)` and `idle_timeout` well under 10 minutes, with no background pings, or the service never sleeps.
  - The daemon and phone WebSockets keep the service awake by design.
  - The plan's assumption that the service sleeps with no traffic holds only if no daemon is connected.
- Plans: Free-plan services are always serverless; Hobby is $5/month and can run always-on (https://docs.railway.com/pricing/free-plan).

### 9.2 Railway networking — **confirmed**
Sources: https://docs.railway.com/networking/public-networking/specs-and-limits , https://docs.railway.com/networking/outbound-networking
- The edge speaks HTTP/1.1 and HTTP/2; WebSockets run over HTTP/1.1.
- Idle keep-alive connections close after 60 s.
- HTTP requests: up to 15 minutes while data keeps flowing, 5 minutes when idle. The request body must finish uploading within 5 minutes.
- **WebSockets have no duration or inactivity limit.** Headers are capped at 32 KB.
- **SSE proxy:** a Messages stream longer than 15 minutes would be cut off. Send pings to keep data flowing, and expect very long agent turns to need non-SSE handling.
- Outbound IPv6 is **opt-in per service** (Settings toggle, or `railway outbound-network ipv6`). Enable it to reach Supabase's direct, IPv6-only Postgres.

### 9.3 Railway config — **confirmed** (gaps **unconfirmed**)
Sources: https://docs.railway.com/infrastructure-as-code , https://docs.railway.com/infrastructure-as-code/reference , https://docs.railway.com/deployments/healthchecks
- **`railway.json` / `railway.toml` (Config as Code) is deprecated.** New services cannot opt in, and existing files stop being read on 2027-01-01. The replacement is TypeScript IaC:
```ts
// .railway/railway.ts   (npm install railway)
import { defineRailway, project, service, github, preserve } from "railway/iac";
export default defineRailway(project("nanode", {
  services: {
    api: service({
      source: github("<o>/nanode", { branch: "main", rootDirectory: "/" }),
      healthcheck: "/health", healthcheckTimeout: 60,
      env: { RUST_LOG: "info", SUPABASE_SECRET_KEY: preserve() },
    }),
  },
}));
```
- CLI: `railway config init|pull|plan|apply`. GitHub Action: `railwayapp/config@v1`.
- No IaC key for serverless or outbound IPv6 is documented — **unconfirmed**; set both in the dashboard.
- Dockerfile: auto-detected at the repo root, or set with the `RAILWAY_DOCKERFILE_PATH` variable. Nanode's is `images/control/Dockerfile`; its header lists the service settings (checked again on 2026-12-03: config as code is still deprecated, with the same cut-off).
- Runtime:
  - Railway injects `PORT`; bind to `0.0.0.0:$PORT` (or `[::]`).
  - Health checks run **only at deploy time**. They need a 2xx from `Host: healthcheck.railway.app`, within a timeout of 300 s by default (`RAILWAY_HEALTHCHECK_TIMEOUT_SEC`). There is no ongoing liveness probe.

### 9.4 Render (fallback) — **confirmed** unless marked
Sources: https://render.com/docs/blueprint-spec , https://render.com/docs/free , https://render.com/docs/websocket , https://render.com/docs/compute-plans
```yaml
# render.yaml
services:
  - type: web
    runtime: docker
    name: nanode-api
    dockerfilePath: ./Dockerfile
    dockerContext: .
    healthCheckPath: /health
    plan: free          # or 0.5c-512mb (legacy "starter"), 1c-2g
    envVars:
      - key: SUPABASE_SECRET_KEY
        sync: false     # prompt in dashboard, never in git
```
- The free plan gives 0.1 CPU and 512 MB, with 750 instance-hours per month. It **spins down after 15 minutes without inbound traffic** (HTTP requests or WebSocket messages), and waking takes about a minute. Paid plans never spin down.
- The `0.5c-512mb` price of $7 in the plan is **unconfirmed**.
- Render's rule is inbound-based where Railway's is outbound-based, so cron pokes wake Render, but cold starts are slow.
- WebSockets have no fixed timeout but drop when an instance is replaced. SIGTERM gives a 30 s grace period, configurable up to 300 s.
- The default port is 10000 (it honours `PORT`). HTTP health checks time out after 5 s.

---

## What a local fake must emulate

Each base URL comes from config (see Environment variables), so tests point at local fakes. Only the minimum each service needs is listed.

### Supabase Auth
- `GET /auth/v1/.well-known/jwks.json`: ES256 JWK(s) with `kid` and `alg`. Test hooks:
  - add a standby key and rotate to it;
  - revoke a key;
  - serve an RS256 key;
  - serve an empty key set (HS256-only project).
- `POST /auth/v1/token?grant_type=password|refresh_token|id_token`:
  - Requires `apikey`. Mints a JWT with every claim in §1.3: `iss` = fake base + `/auth/v1`, `aud` = `authenticated`, and a configurable `exp`.
  - Refresh tokens are single-use; reuse gets 400.
  - `id_token` accepts a fake Apple token and enforces the nonce rule `sha256hex(raw) == claim`.
  - Returns the token-response shape from §2.2.
- `GET /auth/v1/user`: 200 with the user for a valid token, 401 otherwise.
- `POST /auth/v1/admin/users`: the secret key is required; creates a user.
- Error body: `{"code":…,"error_code":"…","msg":"…"}`. The exact shape is **unconfirmed**; the control plane should only depend on the status code.
- Alternative: `supabase start` runs the real Auth, Postgres and Storage locally. Heavier, but exact.

### Postgres
- Real Postgres 15+ (testcontainers, or `supabase start`).
- Stub the `auth` schema: `auth.uid()` and `auth.jwt()` read `request.jwt.claims`, plus the `anon` and `authenticated` roles, so RLS migrations apply.
- `pg_cron` and `pg_net` are not needed; tests call the cron endpoints directly.

### S3 (Storage)
- Path-style `/{prefix}/{bucket}/{key}` behind an arbitrary prefix (`/storage/v1/s3`), so the trailing-slash endpoint bug is exercised.
- Operations: PutObject, GetObject (single Range), HeadObject, DeleteObject, ListObjectsV2, and multipart Create / UploadPart / Complete / Abort.
- SigV4 header auth and **presigned GET/PUT** query auth with expiry; expired requests get 403.
- `413 EntityTooLarge` above a configurable size.
- Ignores checksum headers (same as Supabase).
- MinIO or an in-memory fake both work. MinIO has no path prefix, so the endpoint config must allow an empty prefix.

### APNs
- h2c, or h2 with a self-signed certificate: `POST /3/device/{token}`.
- Validates:
  - `authorization: bearer` is an ES256 JWT with the expected `kid` and `iss`, and an `iat` younger than 60 minutes; otherwise 403 `ExpiredProviderToken` or `InvalidProviderToken`;
  - `apns-topic` (400 `MissingTopic`);
  - `apns-push-type`;
  - background pushes must use priority 5;
  - payload ≤ 4096 bytes (413).
- Programmable tokens:
  - one returns 400 `BadDeviceToken`;
  - one returns 410 `Unregistered` with `timestamp`;
  - one returns 429 or 503.
- Success returns 200 with an empty body and echoes `apns-id`.
- Records requests for assertions.

### GitHub (REST, git, webhooks)
- REST, with `X-GitHub-Api-Version` accepted:
  - `GET /repos/{o}/{r}/installation` returns `{id}`.
  - `POST /app/installations/{id}/access_tokens`:
    - Verifies the RS256 app JWT (`iss`, `exp` − `iat` ≤ 600).
    - Honours `repositories` and `permissions`.
    - Returns a **≥520-character `ghs_…` token containing dots** and an `expires_at`. The token is accepted until expiry, then 401.
  - `POST /repos/{o}/{r}/pulls` returns 201 `{number, html_url}`, or 422 if the head branch is missing.
  - `GET /repos/{o}/{r}/actions/runs/{id}/jobs` returns jobs with steps.
  - `GET /repos/{o}/{r}/actions/jobs/{id}/logs` returns 302 to a fake-hosted text URL that expires.
- Git smart HTTP: `git http-backend` (CGI) over local bare repos, with Basic auth user `x-access-token` and password = a valid token. Pushes need the token's `contents: write`.
- Webhook sender (a test helper), posting to the control plane:
  - Raw JSON body, signed `X-Hub-Signature-256` (HMAC-SHA256), `X-GitHub-Event`, and a unique `X-GitHub-Delivery`.
  - Payloads: `workflow_run` completed with failure or success, `check_suite` completed, and `installation` created or deleted.
  - Can **redeliver** the same delivery id, to test idempotency.
  - Can send a bad signature, which must get 401.

### Anthropic Messages
- `POST /v1/messages` requires `x-api-key` and `anthropic-version`, and records the forwarded headers (including `anthropic-beta`). Scripted responses:
  - non-streaming JSON with `usage` (§8.3) and a `request-id` header;
  - SSE in exact event order: `message_start` with usage, `content_block_*` (text and `tool_use` with `input_json_delta`), `ping`, one or more `message_delta` with **cumulative** usage, then `message_stop`;
  - `event: error` (`overloaded_error`) after a 200 header;
  - a stream that stalls (no bytes) for N seconds, and one the client cancels;
  - HTTP 429 with `retry-after` and `anthropic-ratelimit-*` headers; 429 spend-cap with no `retry-after`; 529; 400. All use the §8.4 body with `request_id`.
- `POST /v1/messages/count_tokens` returns `{"input_tokens":N}`.

### Where the fakes are
Phase 1 built the Anthropic, Supabase Auth and GitHub fakes in `crates/nanode-fakes` (modules `anthropic`, `supabase_auth`, `github`; binary `nanode-fakes`). Their module docs list what each checks and every behaviour they guess. Facts checked while building them, beyond the sections above:
- The Supabase JWKS endpoint is public: the docs fetch it with a plain `createRemoteJWKSet` and no `apikey`. Its response carries `cache-control: public, max-age=600`. **confirmed** (https://supabase.com/docs/guides/auth/signing-keys, supabase/auth issue 1724).
- GitHub refuses REST requests without a `User-Agent` header (403). Give reqwest one. **confirmed** (https://docs.github.com/en/rest/using-the-rest-api/getting-started-with-the-rest-api, "User-Agent"). The same page says an App JWT must use `Authorization: Bearer`, while installation tokens may use `Bearer` or `token`.
- The Messages API reference lists `anthropic-version` as optional; the fake requires it, as this section and the phase-1 spec do. Consecutive messages with the same role are merged by the API, not refused.

---

## Environment variables

This table is the plan made before the code. The list the control plane reads is `.env.example`, with a comment for each, and the same list in code is `crates/nanode-control/src/config/vars.rs`; a test fails when the two differ, and `nanode-control --check-config` reports against it. Of the names below, `S3_FORCE_PATH_STYLE`, `SIGNED_URL_TTL_SECS`, `SUPABASE_PUBLISHABLE_KEY` and `SUPABASE_SECRET_KEY` are not read by the control plane (addressing is always path-style, link lifetimes are fixed in the code, the publishable key is the command-line client's setting, and nothing calls the admin APIs yet).

`S` = secret: keep it out of git and logs; on Railway set it with `preserve()`, on Render with `sync: false`. Every `*_URL` exists so tests can point at fakes.

| Name | S | Purpose / example |
|---|---|---|
| `PORT` | | listen port (injected by Railway and Render) |
| `PUBLIC_BASE_URL` | | `https://api.nanode.dev`; used in links and webhook setup |
| `RUST_LOG` | | `info,nanode=debug` |
| `DATABASE_URL` | S | Supavisor session (5432) or direct URL, `?sslmode=require` |
| `DATABASE_MAX_CONNECTIONS` | | e.g. 5; Supavisor has per-plan client limits |
| `DATABASE_IDLE_TIMEOUT_SECS` | | e.g. 120; must be under about 10 minutes so Railway can sleep |
| `SUPABASE_URL` | | `https://<ref>.supabase.co` |
| `SUPABASE_JWT_ISSUER` | | default `${SUPABASE_URL}/auth/v1` |
| `SUPABASE_JWKS_URL` | | default `${SUPABASE_JWT_ISSUER}/.well-known/jwks.json` |
| `SUPABASE_JWT_AUDIENCE` | | `authenticated` |
| `SUPABASE_PUBLISHABLE_KEY` | | `sb_publishable_…`; only for calling `/auth/v1/user`; not secret |
| `SUPABASE_SECRET_KEY` | S | `sb_secret_…`; admin Auth calls and Storage REST signing |
| `S3_ENDPOINT` | | `https://<ref>.storage.supabase.co/storage/v1/s3` (code appends `/`) |
| `S3_REGION` | | project region, e.g. `eu-west-2`; `local` for dev |
| `S3_BUCKET` | | e.g. `videos` |
| `S3_ACCESS_KEY_ID` | S | Storage S3 access key |
| `S3_SECRET_ACCESS_KEY` | S | Storage S3 secret |
| `S3_FORCE_PATH_STYLE` | | `true` |
| `SIGNED_URL_TTL_SECS` | | e.g. 300; lifetime of video links |
| `CRON_SHARED_SECRET` | S | Bearer token Supabase Cron sends; the same value is stored in Vault |
| `APNS_BASE_URL` | | `https://api.sandbox.push.apple.com` or `https://api.push.apple.com` |
| `APNS_TEAM_ID` | | 10-char Team ID |
| `APNS_KEY_ID` | | 10-char Key ID |
| `APNS_PRIVATE_KEY` | S | `.p8` PEM contents (PKCS#8 P-256) |
| `APNS_TOPICS` | | iOS bundle IDs, comma-separated |
| `GITHUB_API_URL` | | `https://api.github.com` |
| `GITHUB_GIT_URL` | | `https://github.com`; base URL the VM clones from |
| `GITHUB_API_VERSION` | | `2026-03-10` |
| `GITHUB_APP_ID` | | numeric; also needed to recognise `ghs_<APPID>_` tokens |
| `GITHUB_APP_CLIENT_ID` | | `Iv23…`; JWT `iss` |
| `GITHUB_APP_SLUG` | | for the install URL `https://github.com/apps/<slug>/installations/new` |
| `GITHUB_APP_PRIVATE_KEY` | S | RS256 PEM |
| `GITHUB_WEBHOOK_SECRET` | S | HMAC key for `X-Hub-Signature-256` |
| `GITHUB_APP_CLIENT_SECRET` | S | exchanges the linking page's `code` for a user token (decision 0019); the App's callback URL is `<PUBLIC_BASE_URL>/v1/github/callback` |
| `ANTHROPIC_BASE_URL` | | `https://api.anthropic.com` |
| `ANTHROPIC_API_KEY` | S | real key; held only by the control plane |
| `ANTHROPIC_VERSION_DEFAULT` | | `2023-06-01`; used when the VM sends none |
| `ANTHROPIC_ALLOWED_MODELS` | | comma list; the proxy rejects other models (default: Opus 5.5, Fable 5.2, Sonnet 5.5 and Haiku 5.5) |
| `ANTHROPIC_ALLOWED_BETAS` | | comma list of `anthropic-beta` values the proxy passes on (default `interleaved-thinking-2025-05-14`); others are dropped |
| `PROXY_TOKEN_SIGNING_KEY` | S | signs per-thread short-lived proxy tokens given to the VM |
| `DAEMON_TOKEN_SIGNING_KEY` | S | signs daemon WebSocket credentials |
| `PRICING_TABLE_PATH` | | optional; overrides the built-in per-model prices (§8.6) |

### The daemon's variables

`nanode-daemon` runs in the sandbox and reads its own variables. The operator sets none of them: the control plane or the sandbox provider passes them when it starts the daemon, so they are not in `.env.example`.

| Name | Set by | Purpose |
|---|---|---|
| `NANODE_HOME`, `NANODE_WORKSPACE` | the provider | the daemon's state directory and the agent's checkout |
| `NANODE_AGENT_USER` | the provider | the user the agent runs as (Daytona: from `DAYTONA_AGENT_USER`) |
| `NANODE_FIREWALL` | the provider | `metadata` on Daytona: block the cloud metadata address |
| `NANODE_PI_BIN`, `NANODE_EXTENSION_DIR`, `NANODE_CHROMIUM_BIN` | the image's defaults; the control plane for the local provider (from `NANODE_LOCAL_*`) | the agent runtime, its extensions, the browser |
| `NANODE_ALLOW_ROOT_AGENT` | the control plane, local provider only | lets the agent run as root, for development only |
| `NANODE_TERMINAL`, `NANODE_VNC_PASSWORD`, `NANODE_WEB_PATH`, `NANODE_BROWSER_TMP` | the daemon | set for its own children |
| `NANODE_TEST_*` | tests | test-only switches |
