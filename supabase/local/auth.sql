-- Stand-in for the parts of Supabase that Nanode's migrations rely on, for a
-- plain Postgres (tests and local development). Never applied to Supabase,
-- which provides all of this itself.
--
-- Safe to apply more than once, and to apply concurrently to several
-- databases of one server (roles are shared by the whole server).

do $$
begin
  begin
    create role anon nologin;
  exception when duplicate_object or unique_violation then null;
  end;
  begin
    create role authenticated nologin;
  exception when duplicate_object or unique_violation then null;
  end;
  begin
    create role service_role nologin bypassrls;
  exception when duplicate_object or unique_violation then null;
  end;
end
$$;

create schema if not exists auth;

create table if not exists auth.users (
  id uuid primary key,
  email text,
  created_at timestamptz not null default now()
);

-- Supabase's auth.uid(): the `sub` claim of the request's JWT, as PostgREST
-- sets it for the transaction.
create or replace function auth.uid() returns uuid
language sql stable
as $$
  select coalesce(
    nullif(current_setting('request.jwt.claim.sub', true), ''),
    nullif(current_setting('request.jwt.claims', true), '')::jsonb ->> 'sub'
  )::uuid
$$;

create or replace function auth.jwt() returns jsonb
language sql stable
as $$
  select coalesce(nullif(current_setting('request.jwt.claims', true), ''), '{}')::jsonb
$$;

grant usage on schema auth to anon, authenticated;
grant usage on schema public to anon, authenticated;
