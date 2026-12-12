-- A Claude plan run through the real Claude Code (decision 0032;
-- client-protocol.md, Model accounts; data-model.md).
--
-- A thread runs one harness for its life: Pi, as every thread before, or
-- Claude Code. The control plane chooses it when the thread is created.
alter table public.threads
  add column harness text not null default 'pi'
    check (harness in ('pi', 'claude_code'));

-- A user's Claude plan: the setup token `claude setup-token` printed,
-- sealed as a model account is (20261214000000_model_accounts.sql) under
-- associated data of its own, bound to the user. The server never calls
-- Anthropic with it; it goes only into the environment of the `claude`
-- process in the user's own machines. Kept beside the user's Anthropic
-- account, not in it: the account's API key is what takes over when the
-- plan is used up.
create table public.claude_plans (
  user_id uuid primary key references auth.users (id) on delete cascade,
  -- `limited`: used up until `resets_at`, as Claude Code reported it.
  -- `needs_sign_in`: Anthropic refused the token.
  status text not null default 'ok' check (status in ('ok', 'limited', 'needs_sign_in')),
  resets_at timestamptz,
  connected_at timestamptz not null default now(),
  nonce bytea not null check (octet_length(nonce) = 12),
  -- A token is at most 512 bytes.
  ciphertext bytea not null check (octet_length(ciphertext) between 17 and 528),
  key_version integer not null check (key_version > 0),
  updated_at timestamptz not null default now()
);

-- No grant to anon or authenticated; the user's row goes with the user
-- (auth.users), and with the first step of deleting the account.
alter table public.claude_plans enable row level security;
revoke all on table public.claude_plans from anon, authenticated;
