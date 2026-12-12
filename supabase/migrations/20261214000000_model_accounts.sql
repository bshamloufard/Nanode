-- Model accounts: a user's own access to a model provider, used for every
-- model call of theirs to that provider (decisions 0031 to 0033;
-- client-protocol.md, Model accounts; data-model.md). Each provider has a
-- plan slot and a key slot: the plan pays first, and the key takes over
-- while the plan is used up or when there is none.
--
-- A credential is sealed as a secret is (20261207000000_secrets.sql):
-- AES-256-GCM ciphertext with its tag, the 12-byte nonce made for the
-- write, and the version of the key that sealed it. For an API key the
-- plaintext is the key; for a ChatGPT sign-in it is a JSON object holding
-- the access and refresh tokens; for a Claude plan it is the setup token
-- `claude setup-token` printed, which the server never calls Anthropic
-- with. The keys are never in the database.
--
-- No table here is granted to anon or authenticated; a user's rows go with
-- the user (auth.users), and with the first step of deleting the account.

create table public.model_accounts (
  user_id uuid not null references auth.users (id) on delete cascade,
  provider text not null check (provider in ('anthropic', 'openai')),
  -- api_key, or the provider's plan: chatgpt (OpenAI) or claude_plan
  -- (Anthropic).
  kind text not null check (kind in ('api_key', 'chatgpt', 'claude_plan')),
  constraint model_accounts_plan_provider check (
    kind = 'api_key' or (kind = 'chatgpt' and provider = 'openai')
      or (kind = 'claude_plan' and provider = 'anthropic')
  ),
  -- What a person recognises it by: a key's or a Claude plan token's first
  -- characters and last four, or the ChatGPT account's email.
  label text not null,
  -- The ChatGPT plan's name, when OpenAI says.
  plan text,
  -- `limited`: a plan used up until `resets_at`. `needs_sign_in`: the
  -- provider refused it.
  status text not null default 'ok' check (status in ('ok', 'limited', 'needs_sign_in')),
  resets_at timestamptz,
  constraint model_accounts_limited_is_a_plan check (
    status <> 'limited' or (kind <> 'api_key' and resets_at is not null)
  ),
  connected_at timestamptz not null default now(),
  nonce bytea not null check (octet_length(nonce) = 12),
  ciphertext bytea not null check (octet_length(ciphertext) between 17 and 65552),
  key_version integer not null check (key_version > 0),
  -- ChatGPT only: the client id OpenAI issued, which the tokens belong to;
  -- when the access token expires; and the earliest time OpenAI lets it be
  -- refreshed.
  client_id text,
  access_expires_at timestamptz,
  refresh_not_before timestamptz,
  constraint model_accounts_chatgpt_fields check (
    kind <> 'chatgpt' or (client_id is not null and access_expires_at is not null)
  ),
  updated_at timestamptz not null default now(),
  primary key (user_id, provider, kind)
);

-- Sign in with ChatGPT, per user. OpenAI calls the user's Nanode control
-- plane the "agent host": its id is made once, before the first sign-in,
-- and kept, with the client id OpenAI issued to it, across sign-outs, so a
-- later sign-in reuses both.
create table public.chatgpt_hosts (
  user_id uuid primary key references auth.users (id) on delete cascade,
  -- urn:uuid:<a version-4 UUID>
  host_id text not null unique check (host_id ~ '^urn:uuid:[0-9a-f-]{36}$'),
  client_id text,
  created_at timestamptz not null default now()
);

-- A ChatGPT sign-in waiting for its finish: the state's SHA-256 (the state
-- itself is not stored), the PKCE verifier sealed, the OIDC nonce, and the
-- exact redirect URI, which the code exchange repeats.
create table public.chatgpt_sign_ins (
  state_hash bytea primary key check (octet_length(state_hash) = 32),
  user_id uuid not null references auth.users (id) on delete cascade,
  verifier_nonce bytea not null check (octet_length(verifier_nonce) = 12),
  verifier_ciphertext bytea not null check (octet_length(verifier_ciphertext) between 17 and 1024),
  key_version integer not null check (key_version > 0),
  oidc_nonce text not null,
  redirect_uri text not null,
  -- The client id the authorization request named: dynamic_agent_client
  -- for a first registration, else the one OpenAI issued before.
  client_id text not null,
  created_at timestamptz not null default now(),
  expires_at timestamptz not null,
  used_at timestamptz
);

create index chatgpt_sign_ins_user on public.chatgpt_sign_ins (user_id);
create index chatgpt_sign_ins_expires on public.chatgpt_sign_ins (expires_at);

-- A thread runs one harness for its life, chosen by its model's provider
-- when it is created (decision 0032): Claude Code for Anthropic's models,
-- Pi for every other. Threads made before keep Pi.
alter table public.threads
  add column harness text not null default 'pi'
    check (harness in ('pi', 'claude_code'));

-- Who paid for a model call: the user's own API key, or the user's plan
-- (which costs Nanode's ledger nothing). Null on sandbox and storage rows,
-- and on model rows written before model accounts.
alter table public.usage_ledger
  add column paid_by text check (paid_by in ('user_key', 'plan'));

alter table public.model_accounts enable row level security;
alter table public.chatgpt_hosts enable row level security;
alter table public.chatgpt_sign_ins enable row level security;
revoke all on table
  public.model_accounts, public.chatgpt_hosts, public.chatgpt_sign_ins
from anon, authenticated;
