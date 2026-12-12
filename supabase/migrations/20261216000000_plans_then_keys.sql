-- Plans first, then the user's keys, and no server key (decision 0033;
-- client-protocol.md, Model accounts; data-model.md).
--
-- A user may now hold both a ChatGPT sign-in and an OpenAI API key: the
-- plan pays first and the key takes over while the plan is used up. So a
-- model account is one per (user, provider, kind), not one per provider.
-- Rows are kept as they are.
alter table public.model_accounts drop constraint model_accounts_pkey;
alter table public.model_accounts add primary key (user_id, provider, kind);

-- A ChatGPT plan OpenAI found used up: `limited` until `resets_at`.
alter table public.model_accounts add column resets_at timestamptz;
alter table public.model_accounts drop constraint model_accounts_status_check;
alter table public.model_accounts add constraint model_accounts_status_check
  check (status in ('ok', 'limited', 'needs_sign_in'));
alter table public.model_accounts add constraint model_accounts_limited_is_a_plan
  check (status <> 'limited' or (kind = 'chatgpt' and resets_at is not null));

-- usage_ledger.paid_by is unchanged: a model call is now written `user_key`
-- or `plan`; `server` stays allowed for the rows written while the
-- operator's key ran calls. (Its default, `server`, is what sandbox and
-- storage rows carry; it means nothing for them.)
