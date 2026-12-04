-- Every user_id refers to auth.users (data-model.md). A deleted user's rows
-- go with them, except spend: usage_ledger keeps the row and clears user_id.

alter table public.events
  add constraint events_user_id_fkey
  foreign key (user_id) references auth.users (id) on delete cascade;

alter table public.client_messages
  add constraint client_messages_user_id_fkey
  foreign key (user_id) references auth.users (id) on delete cascade;

alter table public.artifacts
  add constraint artifacts_user_id_fkey
  foreign key (user_id) references auth.users (id) on delete cascade;

alter table public.approvals
  add constraint approvals_user_id_fkey
  foreign key (user_id) references auth.users (id) on delete cascade;

alter table public.devices
  add constraint devices_user_id_fkey
  foreign key (user_id) references auth.users (id) on delete cascade;

alter table public.user_secrets
  add constraint user_secrets_user_id_fkey
  foreign key (user_id) references auth.users (id) on delete cascade;

alter table public.github_installations
  add constraint github_installations_user_id_fkey
  foreign key (user_id) references auth.users (id) on delete cascade;

alter table public.usage_ledger alter column user_id drop not null;

alter table public.usage_ledger
  add constraint usage_ledger_user_id_fkey
  foreign key (user_id) references auth.users (id) on delete set null;
