-- Phase 6: linking a GitHub account, the repositories it can push to,
-- branch watches and webhook deliveries (data-model.md; webhooks.md).
--
-- A user may use a repository only through a row of
-- github_installation_repos, written by the linking flow after the user
-- signed in to GitHub and their signed-in client sent the page's link code.
-- Every row of the user's link goes with the user (auth.users) or with the
-- user's next link, which replaces it.

create table public.github_links (
  user_id uuid primary key references auth.users (id) on delete cascade,
  github_user_id bigint not null,
  github_login text not null,
  linked_at timestamptz not null default now()
);

-- Several users may reach one installation: the key is the pair.
alter table public.github_installations drop constraint github_installations_pkey;
alter table public.github_installations add primary key (installation_id, user_id);
create index github_installations_user on public.github_installations (user_id);

create table public.github_installation_repos (
  user_id uuid not null references auth.users (id) on delete cascade,
  installation_id bigint not null,
  repo_id bigint not null,
  full_name text not null,
  primary key (user_id, installation_id, repo_id),
  foreign key (installation_id, user_id)
    references public.github_installations (installation_id, user_id) on delete cascade
);

create index github_installation_repos_name
  on public.github_installation_repos (user_id, lower(full_name));
create index github_installation_repos_installation
  on public.github_installation_repos (installation_id, repo_id);

-- Neither the state in the URL nor the link code the page shows is stored:
-- only their SHA-256.
create table public.github_link_attempts (
  state_hash bytea primary key,
  user_id uuid not null references auth.users (id) on delete cascade,
  expires_at timestamptz not null,
  used_at timestamptz,
  code_hash bytea unique,
  github_user_id bigint,
  github_login text,
  found jsonb
);

create index github_link_attempts_expires on public.github_link_attempts (expires_at);

-- head_at: when GitHub answered the push that set head_sha; a record of
-- an earlier answer arriving later does not move the watch back.
alter table public.thread_watches
  add column ci_failures integer not null default 0,
  add column updated_at timestamptz not null default now(),
  add column head_at timestamptz;

create index thread_watches_branch on public.thread_watches (lower(repo_full_name), branch);

alter table public.webhook_deliveries
  add column event text not null default '',
  add column work jsonb,
  add column processed_at timestamptz;

create index webhook_deliveries_pending on public.webhook_deliveries (received_at)
  where work is not null and processed_at is null;
-- The hourly sweep deletes rows older than seven days.
create index webhook_deliveries_received on public.webhook_deliveries (received_at);

alter table public.github_links enable row level security;
alter table public.github_installation_repos enable row level security;
alter table public.github_link_attempts enable row level security;
revoke all on table
  public.github_links, public.github_installation_repos, public.github_link_attempts
from anon, authenticated;
